#ifndef CAMERINO_GL_COMPOSITOR_H
#define CAMERINO_GL_COMPOSITOR_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define CAM_FLAG_PREMULT 1
#define CAM_FLAG_SWIZZLE 2
#define CAM_FLAG_FLIP 4
#define CAM_FLAG_OPAQUE 8
#define CAM_FLAG_COPY 16
#define CAM_FLAG_MIRROR_H 32
#define CAM_FLAG_MIRROR_V 64

typedef struct CamerinoGL CamerinoGL;
typedef struct CamerinoTarget CamerinoTarget;

CamerinoGL *camerino_gl_create(const char *render_node);
void camerino_gl_destroy(CamerinoGL *gl);
const char *camerino_gl_last_error(void);
int camerino_gl_make_current(CamerinoGL *gl);
void *camerino_gl_egl_display(CamerinoGL *gl);
const char *camerino_gl_drm_card(CamerinoGL *gl);
const char *camerino_gl_drm_render_node(CamerinoGL *gl);

#define CAM_TARGET_RGBA8 0
#define CAM_TARGET_R8 1
#define CAM_TARGET_RG8 2
#define CAM_TARGET_RGB8 3

#define CAM_COLOR_SPACE_BT709 0
#define CAM_COLOR_SPACE_BT601 1

#define CAM_COLOR_RANGE_LIMITED 0
#define CAM_COLOR_RANGE_FULL 1

#define CAM_SCALE_NEAREST 0
#define CAM_SCALE_AREA 1
#define CAM_SCALE_BILINEAR 2
#define CAM_SCALE_BICUBIC 3

CamerinoTarget *camerino_gl_target_new(CamerinoGL *gl, int w, int h);
CamerinoTarget *camerino_gl_target_new_format(CamerinoGL *gl, int w, int h, int format_kind);
void camerino_gl_target_destroy(CamerinoGL *gl, CamerinoTarget *target);
void camerino_gl_target_resize(CamerinoGL *gl, CamerinoTarget *target, int w, int h);
uint32_t camerino_gl_target_texture(CamerinoTarget *target);
int camerino_gl_target_width(CamerinoTarget *target);
int camerino_gl_target_height(CamerinoTarget *target);

void camerino_gl_bind_target(CamerinoGL *gl, CamerinoTarget *target);
void camerino_gl_clear(CamerinoGL *gl, float r, float g, float b, float a);
void camerino_gl_draw_rect(CamerinoGL *gl, CamerinoTarget *target,
                           float x, float y, float w, float h, float radius,
                           float r, float g, float b, float a, float scale);
void camerino_gl_draw_rect_rotated(CamerinoGL *gl, CamerinoTarget *target,
                                   float x, float y, float w, float h, float radius,
                                   float r, float g, float b, float a, float scale,
                                   float rot_deg, float rot_pivot_x, float rot_pivot_y);
void camerino_gl_draw_rect_stroke(CamerinoGL *gl, CamerinoTarget *target,
                                  float x, float y, float w, float h, float radius,
                                  float inner, float outer,
                                  float r, float g, float b, float a, float scale);
void camerino_gl_draw_rect_stroke_rotated(CamerinoGL *gl, CamerinoTarget *target,
                                          float x, float y, float w, float h, float radius,
                                          float inner, float outer,
                                          float r, float g, float b, float a, float scale,
                                          float rot_deg, float rot_pivot_x, float rot_pivot_y);
void camerino_gl_draw_shadow(CamerinoGL *gl, CamerinoTarget *target,
                             float x, float y, float w, float h, float radius,
                             int inner, float offset_x, float offset_y,
                             float blur, float spread,
                             float r, float g, float b, float a, float scale,
                             float rot_deg, float rot_pivot_x, float rot_pivot_y);
void camerino_gl_draw_texture(CamerinoGL *gl, CamerinoTarget *target,
                              uint32_t texture, float tex_w, float tex_h,
                              float x, float y, float w, float h,
                              float crop_l, float crop_t, float crop_r, float crop_b,
                              float opacity, int flags, float scale);
void camerino_gl_draw_texture_filtered(CamerinoGL *gl, CamerinoTarget *target,
                                       uint32_t texture, float tex_w, float tex_h,
                                       float x, float y, float w, float h, float corner_radius,
                                       float crop_l, float crop_t, float crop_r, float crop_b,
                                       float opacity, int flags, float scale, int scale_filter);
void camerino_gl_draw_texture_filtered_rotated(CamerinoGL *gl, CamerinoTarget *target,
                                               uint32_t texture, float tex_w, float tex_h,
                                               float x, float y, float w, float h,
                                               float corner_radius,
                                               float crop_l, float crop_t, float crop_r, float crop_b,
                                               float opacity, int flags, float scale, int scale_filter,
                                               float rot_deg, float rot_pivot_x, float rot_pivot_y);
void camerino_gl_draw_target(CamerinoGL *gl, CamerinoTarget *target, CamerinoTarget *source,
                             float x, float y, float w, float h, float opacity, float scale);
void camerino_gl_draw_target_ex(CamerinoGL *gl, CamerinoTarget *target, CamerinoTarget *source,
                                float x, float y, float w, float h,
                                float crop_l, float crop_t, float crop_r, float crop_b,
                                float opacity, int flags, float scale);
void camerino_gl_draw_target_ex_filtered(CamerinoGL *gl, CamerinoTarget *target,
                                         CamerinoTarget *source,
                                         float x, float y, float w, float h, float corner_radius,
                                         float crop_l, float crop_t, float crop_r, float crop_b,
                                         float opacity, int flags, float scale, int scale_filter);
void camerino_gl_draw_target_ex_filtered_rotated(CamerinoGL *gl, CamerinoTarget *target,
                                                 CamerinoTarget *source,
                                                 float x, float y, float w, float h,
                                                 float corner_radius,
                                                 float crop_l, float crop_t, float crop_r,
                                                 float crop_b,
                                                 float opacity, int flags, float scale,
                                                 int scale_filter,
                                                 float rot_deg, float rot_pivot_x,
                                                 float rot_pivot_y);
void camerino_gl_draw_target_masked(CamerinoGL *gl, CamerinoTarget *target,
                                    CamerinoTarget *source,
                                    float x, float y, float w, float h,
                                    float opacity, int flags, float scale,
                                    float mask_x, float mask_y, float mask_w, float mask_h,
                                    float mask_radius, float mask_pivot_x, float mask_pivot_y,
                                    float mask_rot_deg);

void camerino_gl_filter_normalize(CamerinoGL *gl, CamerinoTarget *dst, uint32_t texture, int flags);
void camerino_gl_filter_copy_region(CamerinoGL *gl, CamerinoTarget *dst,
                                    uint32_t texture, float src_w, float src_h,
                                    float src_x, float src_y);
void camerino_gl_filter_color_correction(CamerinoGL *gl, CamerinoTarget *dst, CamerinoTarget *src,
                                         float brightness, float contrast, float saturation,
                                         float hue, float gamma);
void camerino_gl_filter_chroma_key(CamerinoGL *gl, CamerinoTarget *dst, CamerinoTarget *src,
                                   float key_r, float key_g, float key_b,
                                   float similarity, float smoothness, float spill);
void camerino_gl_filter_blur(CamerinoGL *gl, CamerinoTarget *dst, CamerinoTarget *src,
                             float radius, int vertical);
void camerino_gl_filter_tint_alpha(CamerinoGL *gl, CamerinoTarget *dst, CamerinoTarget *src,
                                   float r, float g, float b, float a);
void camerino_gl_filter_mask_ema(CamerinoGL *gl, CamerinoTarget *dst, CamerinoTarget *src,
                                 uint32_t raw_mask, uint32_t prev_mask, float k, int reset);
void camerino_gl_filter_apply_mask(CamerinoGL *gl, CamerinoTarget *dst, CamerinoTarget *src,
                                   uint32_t mask_texture, float feather);

uint32_t camerino_gl_texture_create(CamerinoGL *gl, int w, int h, const void *pixels);
void camerino_gl_texture_update(CamerinoGL *gl, uint32_t texture, int w, int h, const void *pixels);
uint32_t camerino_gl_texture_create_r8(CamerinoGL *gl, int w, int h, const void *pixels);
void camerino_gl_texture_update_r8(CamerinoGL *gl, uint32_t texture, int w, int h, const void *pixels);
void camerino_gl_texture_destroy(CamerinoGL *gl, uint32_t texture);
int camerino_gl_texture_bind_egl_image(CamerinoGL *gl, uint32_t texture, void *egl_image);
int camerino_gl_texture_update_dmabuf(CamerinoGL *gl, uint32_t texture, int w, int h,
                                      uint32_t fourcc, uint64_t modifier, int fd,
                                      int offset, int stride);
int camerino_gl_query_dmabuf_modifiers(CamerinoGL *gl, uint32_t fourcc,
                                       uint64_t *modifiers, int max_modifiers);
int camerino_gl_has_dmabuf_export(CamerinoGL *gl);
int camerino_gl_target_export_dmabuf(CamerinoGL *gl, CamerinoTarget *target,
                                     uint32_t *out_fourcc, uint64_t *out_modifier,
                                     int *out_fd, int *out_stride, int *out_offset);
int camerino_gl_read_target(CamerinoGL *gl, CamerinoTarget *target, uint8_t *dst);
int camerino_gl_convert_yuv(CamerinoGL *gl, CamerinoTarget *src,
                            CamerinoTarget *y, CamerinoTarget *u,
                            int color_space, int color_range);
int camerino_gl_read_plane(CamerinoGL *gl, CamerinoTarget *target, uint8_t *dst);

int camerino_gl_async_readback_supported(CamerinoGL *gl);
uint32_t camerino_gl_pbo_create(CamerinoGL *gl, int size);
void camerino_gl_pbo_destroy(CamerinoGL *gl, uint32_t pbo);
void *camerino_gl_read_planes_to_pbo(CamerinoGL *gl, CamerinoTarget *y,
                                      CamerinoTarget *u,
                                      uint32_t pbo, int frame_len);
int camerino_gl_sync_ready(CamerinoGL *gl, void *sync, uint64_t timeout_ns);
int camerino_gl_pbo_copy(CamerinoGL *gl, uint32_t pbo, int size, uint8_t *dst);
void camerino_gl_sync_destroy(CamerinoGL *gl, void *sync);

#ifdef __cplusplus
}
#endif

#endif
