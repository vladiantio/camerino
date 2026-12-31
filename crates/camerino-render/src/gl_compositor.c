#define _GNU_SOURCE
#include "gl_compositor.h"

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>
#include <fcntl.h>
#include <gbm.h>
#include <math.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#ifndef GL_RED
#define GL_RED 0x1903
#endif
#ifndef GL_RG
#define GL_RG 0x8227
#endif
#ifndef GL_R8
#define GL_R8 0x8229
#endif
#ifndef GL_RG8
#define GL_RG8 0x822B
#endif
#ifndef GL_RGB8
#define GL_RGB8 0x8051
#endif
#ifndef GL_PIXEL_PACK_BUFFER
#define GL_PIXEL_PACK_BUFFER 0x88EB
#endif
#ifndef GL_STREAM_READ
#define GL_STREAM_READ 0x88E1
#endif
#ifndef GL_MAP_READ_BIT
#define GL_MAP_READ_BIT 0x0001
#endif
#ifndef GL_SYNC_GPU_COMMANDS_COMPLETE
#define GL_SYNC_GPU_COMMANDS_COMPLETE 0x9117
#endif
#ifndef GL_SYNC_FLUSH_COMMANDS_BIT
#define GL_SYNC_FLUSH_COMMANDS_BIT 0x0001
#endif
#ifndef GL_ALREADY_SIGNALED
#define GL_ALREADY_SIGNALED 0x911A
#endif
#ifndef GL_TIMEOUT_EXPIRED
#define GL_TIMEOUT_EXPIRED 0x911B
#endif
#ifndef GL_CONDITION_SATISFIED
#define GL_CONDITION_SATISFIED 0x911C
#endif
#ifndef GL_WAIT_FAILED
#define GL_WAIT_FAILED 0x911D
#endif

typedef void (*PFNGLIMAGE2D)(GLenum, GLeglImageOES);
typedef void *(*CAMPFNGLMAPBUFFERRANGE)(GLenum, intptr_t, ptrdiff_t, GLbitfield);
typedef GLboolean (*CAMPFNGLUNMAPBUFFER)(GLenum);
typedef void *(*CAMPFNGLFENCESYNC)(GLenum, GLbitfield);
typedef GLenum (*CAMPFNGLCLIENTWAITSYNC)(void *, GLbitfield, uint64_t);
typedef void (*CAMPFNGLDELETESYNC)(void *);

struct CamerinoGL {
    int drm_fd;
    struct gbm_device *gbm;
    EGLDisplay egl;
    EGLContext ctx;
    EGLConfig cfg;
    char card[64];
    char render[64];
    GLuint prog;
    GLint a_pos;
    GLint a_uv;
    GLint a_canvas;
    GLint u_tex;
    GLint u_swizzle;
    GLint u_opacity;
    GLint u_premult;
    GLint u_opaque;
    GLint u_tex_size;
    GLint u_crop_min;
    GLint u_crop_max;
    GLint u_footprint;
    GLint u_filter;
    GLint u_rect_min;
    GLint u_rect_size;
    GLint u_radius;
    GLint u_corner_aa;
    GLint u_mask_mode;
    GLint u_mask_pivot;
    GLint u_mask_rot;
    GLint u_mask_rect_min;
    GLint u_mask_rect_size;
    GLint u_mask_radius;
    GLuint vbo;
    GLuint shape_prog;
    GLint shape_a_pos;
    GLint shape_a_canvas;
    GLint shape_u_center;
    GLint shape_u_half;
    GLint shape_u_color;
    GLint shape_u_inner;
    GLint shape_u_outer;
    GLint shape_u_hollow;
    GLint shape_u_aa;
    GLint shape_u_radius;
    GLuint shadow_prog;
    GLint shadow_a_pos;
    GLint shadow_a_canvas;
    GLint shadow_u_center;
    GLint shadow_u_half;
    GLint shadow_u_radius;
    GLint shadow_u_offset;
    GLint shadow_u_blur;
    GLint shadow_u_spread;
    GLint shadow_u_inner;
    GLint shadow_u_aa;
    GLint shadow_u_color;
    GLuint filter_prog;
    GLint filter_a_pos;
    GLint filter_u_tex;
    GLint filter_u_tex2;
    GLint filter_u_tex3;
    GLint filter_u_size;
    GLint filter_u_mode;
    GLint filter_u_flip;
    GLint filter_u_swizzle;
    GLint filter_u_premult;
    GLint filter_u_opaque;
    GLint filter_u_p0;
    GLint filter_u_p1;
    GLint filter_u_p2;
    GLint filter_u_p3;
    GLint filter_u_p4;
    GLint filter_u_p5;
    GLuint yuv_prog;
    GLint yuv_a_pos;
    GLint yuv_u_tex;
    GLint yuv_u_src_size;
    GLint yuv_u_plane;
    GLint yuv_u_kr;
    GLint yuv_u_kb;
    GLint yuv_u_full_range;
    PFNGLIMAGE2D image_target;
    PFNEGLCREATEIMAGEKHRPROC create_image;
    PFNEGLDESTROYIMAGEKHRPROC destroy_image;
    PFNEGLQUERYDMABUFMODIFIERSEXTPROC query_dmabuf_modifiers;
    PFNEGLEXPORTDMABUFIMAGEQUERYMESAPROC export_dmabuf_query;
    PFNEGLEXPORTDMABUFIMAGEMESAPROC export_dmabuf_image;
    CAMPFNGLMAPBUFFERRANGE map_buffer_range;
    CAMPFNGLUNMAPBUFFER unmap_buffer;
    CAMPFNGLFENCESYNC fence_sync;
    CAMPFNGLCLIENTWAITSYNC client_wait_sync;
    CAMPFNGLDELETESYNC delete_sync;
    int async_readback;
};

struct CamerinoTarget {
    GLuint fbo;
    GLuint tex;
    int w;
    int h;
    GLenum internal_format;
    GLenum format;
    int channels;
};

static char g_error[512] = "";

static void set_error(const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(g_error, sizeof(g_error), fmt, ap);
    va_end(ap);
}

const char *camerino_gl_last_error(void)
{
    return g_error;
}

static GLuint compile_shader(GLenum type, const char *src)
{
    GLuint sh = glCreateShader(type);
    glShaderSource(sh, 1, &src, NULL);
    glCompileShader(sh);
    GLint ok = 0;
    glGetShaderiv(sh, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetShaderInfoLog(sh, sizeof(log), NULL, log);
        set_error("shader compile failed: %s", log);
        glDeleteShader(sh);
        return 0;
    }
    return sh;
}

/* Fragment shaders must use highp: texture and canvas coordinates span
 * thousands of pixels, while mediump (FP16) quantizes them to whole pixels,
 * visibly shifting and blurring rendered content at canvas resolution. */
static int init_shader(CamerinoGL *gl)
{
    static const char *vs =
        "attribute vec2 a_pos;\n"
        "attribute vec2 a_uv;\n"
        "attribute vec2 a_canvas;\n"
        "varying vec2 v_uv;\n"
        "varying vec2 v_canvas;\n"
        "void main() {\n"
        "  gl_Position = vec4(a_pos, 0.0, 1.0);\n"
        "  v_uv = a_uv;\n"
        "  v_canvas = a_canvas;\n"
        "}\n";
    static const char *fs =
        "precision highp float;\n"
        "uniform sampler2D u_tex;\n"
        "uniform vec2 u_tex_size;\n"
        "uniform vec2 u_crop_min;\n"
        "uniform vec2 u_crop_max;\n"
        "uniform vec2 u_footprint;\n"
        "uniform int u_filter;\n"
        "uniform vec2 u_rect_min;\n"
        "uniform vec2 u_rect_size;\n"
        "uniform float u_radius;\n"
        "uniform float u_corner_aa;\n"
        "uniform float u_mask_mode;\n"
        "uniform vec2 u_mask_pivot;\n"
        "uniform vec2 u_mask_rot;\n"
        "uniform vec2 u_mask_rect_min;\n"
        "uniform vec2 u_mask_rect_size;\n"
        "uniform float u_mask_radius;\n"
        "uniform float u_swizzle;\n"
        "uniform float u_opacity;\n"
        "uniform float u_premult;\n"
        "uniform float u_opaque;\n"
        "varying vec2 v_uv;\n"
        "varying vec2 v_canvas;\n"
        "vec4 sample_tex(vec2 p) {\n"
        "  return texture2D(u_tex, p / u_tex_size);\n"
        "}\n"
        "vec4 sample_tap(vec2 p) {\n"
        "  return sample_tex(clamp(p, u_crop_min, u_crop_max));\n"
        "}\n"
        "vec4 sample_nearest(vec2 p) {\n"
        "  vec2 c = clamp(p, u_crop_min, u_crop_max);\n"
        "  return sample_tex(floor(c) + 0.5);\n"
        "}\n"
        "vec4 sample_area(vec2 p) {\n"
        "  if (u_footprint.x < 1.0 || u_footprint.y < 1.0) {\n"
        "    return sample_tap(p);\n"
        "  }\n"
        "  float nx = clamp(ceil(u_footprint.x), 1.0, 3.0);\n"
        "  float ny = clamp(ceil(u_footprint.y), 1.0, 3.0);\n"
        "  vec2 origin = p - u_footprint * 0.5;\n"
        "  vec4 sum = vec4(0.0);\n"
        "  for (int j = 0; j < 3; j++) {\n"
        "    if (float(j) < ny) {\n"
        "      for (int i = 0; i < 3; i++) {\n"
        "        if (float(i) < nx) {\n"
        "          vec2 q = origin + vec2((float(i) + 0.5) * u_footprint.x / nx,\n"
        "                                 (float(j) + 0.5) * u_footprint.y / ny);\n"
        "          sum += sample_tap(q);\n"
        "        }\n"
        "      }\n"
        "    }\n"
        "  }\n"
        "  return sum / (nx * ny);\n"
        "}\n"
        "vec4 sample_bicubic(vec2 p) {\n"
        "  vec2 g = p - 0.5;\n"
        "  vec2 b = floor(g);\n"
        "  vec2 f = g - b;\n"
        "  float fx2 = f.x * f.x;\n"
        "  float fx3 = fx2 * f.x;\n"
        "  float fy2 = f.y * f.y;\n"
        "  float fy3 = fy2 * f.y;\n"
        "  float wx0 = -0.5 * fx3 + fx2 - 0.5 * f.x;\n"
        "  float wx1 = 1.5 * fx3 - 2.5 * fx2 + 1.0;\n"
        "  float wx2 = -1.5 * fx3 + 2.0 * fx2 + 0.5 * f.x;\n"
        "  float wx3 = 0.5 * fx3 - 0.5 * fx2;\n"
        "  float wy0 = -0.5 * fy3 + fy2 - 0.5 * f.y;\n"
        "  float wy1 = 1.5 * fy3 - 2.5 * fy2 + 1.0;\n"
        "  float wy2 = -1.5 * fy3 + 2.0 * fy2 + 0.5 * f.y;\n"
        "  float wy3 = 0.5 * fy3 - 0.5 * fy2;\n"
        "  float x0 = b.x - 0.5;\n"
        "  float y0 = b.y - 0.5;\n"
        "  vec4 row0 = sample_tap(vec2(x0, y0)) * wx0\n"
        "            + sample_tap(vec2(x0 + 1.0, y0)) * wx1\n"
        "            + sample_tap(vec2(x0 + 2.0, y0)) * wx2\n"
        "            + sample_tap(vec2(x0 + 3.0, y0)) * wx3;\n"
        "  vec4 row1 = sample_tap(vec2(x0, y0 + 1.0)) * wx0\n"
        "            + sample_tap(vec2(x0 + 1.0, y0 + 1.0)) * wx1\n"
        "            + sample_tap(vec2(x0 + 2.0, y0 + 1.0)) * wx2\n"
        "            + sample_tap(vec2(x0 + 3.0, y0 + 1.0)) * wx3;\n"
        "  vec4 row2 = sample_tap(vec2(x0, y0 + 2.0)) * wx0\n"
        "            + sample_tap(vec2(x0 + 1.0, y0 + 2.0)) * wx1\n"
        "            + sample_tap(vec2(x0 + 2.0, y0 + 2.0)) * wx2\n"
        "            + sample_tap(vec2(x0 + 3.0, y0 + 2.0)) * wx3;\n"
        "  vec4 row3 = sample_tap(vec2(x0, y0 + 3.0)) * wx0\n"
        "            + sample_tap(vec2(x0 + 1.0, y0 + 3.0)) * wx1\n"
        "            + sample_tap(vec2(x0 + 2.0, y0 + 3.0)) * wx2\n"
        "            + sample_tap(vec2(x0 + 3.0, y0 + 3.0)) * wx3;\n"
        "  return row0 * wy0 + row1 * wy1 + row2 * wy2 + row3 * wy3;\n"
        "}\n"
        "void main() {\n"
        "  vec2 p = v_uv * u_tex_size;\n"
        "  vec4 c;\n"
        "  if (u_filter == 0) {\n"
        "    c = sample_nearest(p);\n"
        "  } else if (u_filter == 1) {\n"
        "    c = sample_area(p);\n"
        "  } else if (u_filter == 3) {\n"
        "    c = sample_bicubic(p);\n"
        "  } else {\n"
        "    c = sample_tap(p);\n"
        "  }\n"
        "  c.rgb = mix(c.rgb, c.bgr, u_swizzle);\n"
        "  float cov = 1.0;\n"
        "  if (u_mask_mode > 0.5) {\n"
        "    vec2 dm = v_canvas - u_mask_pivot;\n"
        "    vec2 pm = u_mask_pivot + vec2(dm.x * u_mask_rot.x + dm.y * u_mask_rot.y,\n"
        "                                  -dm.x * u_mask_rot.y + dm.y * u_mask_rot.x);\n"
        "    vec2 half_size = u_mask_rect_size * 0.5;\n"
        "    vec2 center = u_mask_rect_min + half_size;\n"
        "    float mr = clamp(u_mask_radius, 0.0, min(half_size.x, half_size.y));\n"
        "    vec2 q = abs(pm - center) - (half_size - vec2(mr));\n"
        "    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - mr;\n"
        "    cov = 1.0 - smoothstep(-u_corner_aa, u_corner_aa, d);\n"
        "  } else if (u_radius > 0.0) {\n"
        "    vec2 half_size = u_rect_size * 0.5;\n"
        "    vec2 center = u_rect_min + half_size;\n"
        "    float r = min(u_radius, min(half_size.x, half_size.y));\n"
        "    vec2 q = abs(v_canvas - center) - (half_size - vec2(r));\n"
        "    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;\n"
        "    cov = 1.0 - smoothstep(-u_corner_aa, u_corner_aa, d);\n"
        "  }\n"
        "  c.a = mix(c.a, 1.0, u_opaque);\n"
        "  float alpha = u_opacity * cov;\n"
        "  c.a *= alpha;\n"
        "  if (u_premult > 0.5) c.rgb *= alpha;\n"
        "  gl_FragColor = c;\n"
        "}\n";
    GLuint v = compile_shader(GL_VERTEX_SHADER, vs);
    if (!v)
        return 0;
    GLuint f = compile_shader(GL_FRAGMENT_SHADER, fs);
    if (!f) {
        glDeleteShader(v);
        return 0;
    }
    gl->prog = glCreateProgram();
    glAttachShader(gl->prog, v);
    glAttachShader(gl->prog, f);
    glLinkProgram(gl->prog);
    glDeleteShader(v);
    glDeleteShader(f);
    GLint ok = 0;
    glGetProgramiv(gl->prog, GL_LINK_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetProgramInfoLog(gl->prog, sizeof(log), NULL, log);
        set_error("shader link failed: %s", log);
        glDeleteProgram(gl->prog);
        gl->prog = 0;
        return 0;
    }
    gl->a_pos = glGetAttribLocation(gl->prog, "a_pos");
    gl->a_uv = glGetAttribLocation(gl->prog, "a_uv");
    gl->a_canvas = glGetAttribLocation(gl->prog, "a_canvas");
    gl->u_tex = glGetUniformLocation(gl->prog, "u_tex");
    gl->u_swizzle = glGetUniformLocation(gl->prog, "u_swizzle");
    gl->u_opacity = glGetUniformLocation(gl->prog, "u_opacity");
    gl->u_premult = glGetUniformLocation(gl->prog, "u_premult");
    gl->u_opaque = glGetUniformLocation(gl->prog, "u_opaque");
    gl->u_tex_size = glGetUniformLocation(gl->prog, "u_tex_size");
    gl->u_crop_min = glGetUniformLocation(gl->prog, "u_crop_min");
    gl->u_crop_max = glGetUniformLocation(gl->prog, "u_crop_max");
    gl->u_footprint = glGetUniformLocation(gl->prog, "u_footprint");
    gl->u_filter = glGetUniformLocation(gl->prog, "u_filter");
    gl->u_rect_min = glGetUniformLocation(gl->prog, "u_rect_min");
    gl->u_rect_size = glGetUniformLocation(gl->prog, "u_rect_size");
    gl->u_radius = glGetUniformLocation(gl->prog, "u_radius");
    gl->u_corner_aa = glGetUniformLocation(gl->prog, "u_corner_aa");
    gl->u_mask_mode = glGetUniformLocation(gl->prog, "u_mask_mode");
    gl->u_mask_pivot = glGetUniformLocation(gl->prog, "u_mask_pivot");
    gl->u_mask_rot = glGetUniformLocation(gl->prog, "u_mask_rot");
    gl->u_mask_rect_min = glGetUniformLocation(gl->prog, "u_mask_rect_min");
    gl->u_mask_rect_size = glGetUniformLocation(gl->prog, "u_mask_rect_size");
    gl->u_mask_radius = glGetUniformLocation(gl->prog, "u_mask_radius");
    glGenBuffers(1, &gl->vbo);
    return 1;
}

static int init_shape_shader(CamerinoGL *gl)
{
    static const char *vs =
        "attribute vec2 a_pos;\n"
        "attribute vec2 a_canvas;\n"
        "varying vec2 v_canvas;\n"
        "void main() {\n"
        "  gl_Position = vec4(a_pos, 0.0, 1.0);\n"
        "  v_canvas = a_canvas;\n"
        "}\n";
    static const char *fs =
        "precision highp float;\n"
        "uniform vec2 u_center;\n"
        "uniform vec2 u_half;\n"
        "uniform vec4 u_color;\n"
        "uniform float u_inner;\n"
        "uniform float u_outer;\n"
        "uniform float u_hollow;\n"
        "uniform float u_aa;\n"
        "uniform float u_radius;\n"
        "varying vec2 v_canvas;\n"
        "void main() {\n"
        "  float d;\n"
        "  if (u_radius > 0.0) {\n"
        "    float r = clamp(u_radius, 0.0, min(u_half.x, u_half.y));\n"
        "    vec2 q = abs(v_canvas - u_center) - (u_half - vec2(r));\n"
        "    d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;\n"
        "  } else {\n"
        "    vec2 q = abs(v_canvas - u_center) - u_half;\n"
        "    d = max(q.x, q.y);\n"
        "  }\n"
        "  float cov = 1.0 - smoothstep(u_outer - u_aa, u_outer + u_aa, d);\n"
        "  if (u_hollow > 0.5) {\n"
        "    cov *= smoothstep(u_inner - u_aa, u_inner + u_aa, d);\n"
        "  }\n"
        "  if (cov <= 0.0) discard;\n"
        "  gl_FragColor = vec4(u_color.rgb, u_color.a * cov);\n"
        "}\n";
    GLuint v = compile_shader(GL_VERTEX_SHADER, vs);
    if (!v)
        return 0;
    GLuint f = compile_shader(GL_FRAGMENT_SHADER, fs);
    if (!f) {
        glDeleteShader(v);
        return 0;
    }
    gl->shape_prog = glCreateProgram();
    glAttachShader(gl->shape_prog, v);
    glAttachShader(gl->shape_prog, f);
    glLinkProgram(gl->shape_prog);
    glDeleteShader(v);
    glDeleteShader(f);
    GLint ok = 0;
    glGetProgramiv(gl->shape_prog, GL_LINK_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetProgramInfoLog(gl->shape_prog, sizeof(log), NULL, log);
        set_error("shape shader link failed: %s", log);
        glDeleteProgram(gl->shape_prog);
        gl->shape_prog = 0;
        return 0;
    }
    gl->shape_a_pos = glGetAttribLocation(gl->shape_prog, "a_pos");
    gl->shape_a_canvas = glGetAttribLocation(gl->shape_prog, "a_canvas");
    gl->shape_u_center = glGetUniformLocation(gl->shape_prog, "u_center");
    gl->shape_u_half = glGetUniformLocation(gl->shape_prog, "u_half");
    gl->shape_u_color = glGetUniformLocation(gl->shape_prog, "u_color");
    gl->shape_u_inner = glGetUniformLocation(gl->shape_prog, "u_inner");
    gl->shape_u_outer = glGetUniformLocation(gl->shape_prog, "u_outer");
    gl->shape_u_hollow = glGetUniformLocation(gl->shape_prog, "u_hollow");
    gl->shape_u_aa = glGetUniformLocation(gl->shape_prog, "u_aa");
    gl->shape_u_radius = glGetUniformLocation(gl->shape_prog, "u_radius");
    return 1;
}

static int init_shadow_shader(CamerinoGL *gl)
{
    static const char *vs =
        "attribute vec2 a_pos;\n"
        "attribute vec2 a_canvas;\n"
        "varying vec2 v_canvas;\n"
        "void main() {\n"
        "  gl_Position = vec4(a_pos, 0.0, 1.0);\n"
        "  v_canvas = a_canvas;\n"
        "}\n";
    static const char *fs =
        "precision highp float;\n"
        "uniform vec2 u_center;\n"
        "uniform vec2 u_half;\n"
        "uniform float u_radius;\n"
        "uniform vec2 u_offset;\n"
        "uniform float u_blur;\n"
        "uniform float u_spread;\n"
        "uniform float u_inner;\n"
        "uniform float u_aa;\n"
        "uniform vec4 u_color;\n"
        "varying vec2 v_canvas;\n"
        "float sd_round_rect(vec2 p, vec2 center, vec2 half_size, float radius) {\n"
        "  vec2 q = abs(p - center) - (half_size - vec2(radius));\n"
        "  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;\n"
        "}\n"
        // Abramowitz & Stegun 7.1.26; GLSL ES 1.00 has no erf().
        "float erf_approx(float x) {\n"
        "  float s = sign(x);\n"
        "  float ax = abs(x);\n"
        "  float t = 1.0 / (1.0 + 0.3275911 * ax);\n"
        "  float y = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t\n"
        "      - 0.284496736) * t + 0.254829592) * t * exp(-ax * ax);\n"
        "  return s * y;\n"
        "}\n"
        "float inside_coverage(float d, float sigma, float aa) {\n"
        "  if (sigma <= 0.0) {\n"
        "    return 1.0 - smoothstep(-aa, aa, d);\n"
        "  }\n"
        "  return 0.5 * (1.0 - erf_approx(d / (sigma * 1.41421356)));\n"
        "}\n"
        "void main() {\n"
        "  float corner = clamp(u_radius, 0.0, min(u_half.x, u_half.y));\n"
        "  float sd_sil = sd_round_rect(v_canvas, u_center, u_half, corner);\n"
        "  float sigma = u_blur > 0.0 ? max(u_blur * 0.5, u_aa * 0.7071) : 0.0;\n"
        "  float cov;\n"
        "  if (u_inner > 0.5) {\n"
        "    float clip = 1.0 - smoothstep(-u_aa, u_aa, sd_sil);\n"
        "    vec2 half_hole = u_half - vec2(u_spread);\n"
        "    if (half_hole.x <= 0.0 || half_hole.y <= 0.0) {\n"
        "      cov = 1.0;\n"
        "    } else {\n"
        "      float r_hole = clamp(corner - u_spread, 0.0, min(half_hole.x, half_hole.y));\n"
        "      float d_hole = sd_round_rect(v_canvas, u_center + u_offset, half_hole, r_hole);\n"
        "      cov = 1.0 - inside_coverage(d_hole, sigma, u_aa);\n"
        "    }\n"
        "    cov *= clip;\n"
        "  } else {\n"
        "    vec2 half_shape = u_half + vec2(u_spread);\n"
        "    if (half_shape.x <= 0.0 || half_shape.y <= 0.0) {\n"
        "      discard;\n"
        "    }\n"
        "    float r_shape = clamp(corner + u_spread, 0.0, min(half_shape.x, half_shape.y));\n"
        "    float d_shape = sd_round_rect(v_canvas, u_center + u_offset, half_shape, r_shape);\n"
        "    float clip = smoothstep(-u_aa, u_aa, sd_sil);\n"
        "    cov = inside_coverage(d_shape, sigma, u_aa) * clip;\n"
        "  }\n"
        "  if (cov <= 0.0) discard;\n"
        "  gl_FragColor = vec4(u_color.rgb, u_color.a * cov);\n"
        "}\n";
    GLuint v = compile_shader(GL_VERTEX_SHADER, vs);
    if (!v)
        return 0;
    GLuint f = compile_shader(GL_FRAGMENT_SHADER, fs);
    if (!f) {
        glDeleteShader(v);
        return 0;
    }
    gl->shadow_prog = glCreateProgram();
    glAttachShader(gl->shadow_prog, v);
    glAttachShader(gl->shadow_prog, f);
    glLinkProgram(gl->shadow_prog);
    glDeleteShader(v);
    glDeleteShader(f);
    GLint ok = 0;
    glGetProgramiv(gl->shadow_prog, GL_LINK_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetProgramInfoLog(gl->shadow_prog, sizeof(log), NULL, log);
        set_error("shadow shader link failed: %s", log);
        glDeleteProgram(gl->shadow_prog);
        gl->shadow_prog = 0;
        return 0;
    }
    gl->shadow_a_pos = glGetAttribLocation(gl->shadow_prog, "a_pos");
    gl->shadow_a_canvas = glGetAttribLocation(gl->shadow_prog, "a_canvas");
    gl->shadow_u_center = glGetUniformLocation(gl->shadow_prog, "u_center");
    gl->shadow_u_half = glGetUniformLocation(gl->shadow_prog, "u_half");
    gl->shadow_u_radius = glGetUniformLocation(gl->shadow_prog, "u_radius");
    gl->shadow_u_offset = glGetUniformLocation(gl->shadow_prog, "u_offset");
    gl->shadow_u_blur = glGetUniformLocation(gl->shadow_prog, "u_blur");
    gl->shadow_u_spread = glGetUniformLocation(gl->shadow_prog, "u_spread");
    gl->shadow_u_inner = glGetUniformLocation(gl->shadow_prog, "u_inner");
    gl->shadow_u_aa = glGetUniformLocation(gl->shadow_prog, "u_aa");
    gl->shadow_u_color = glGetUniformLocation(gl->shadow_prog, "u_color");
    return 1;
}

static int init_filter_shader(CamerinoGL *gl)
{
    static const char *vs =
        "attribute vec2 a_pos;\n"
        "void main() {\n"
        "  gl_Position = vec4(a_pos, 0.0, 1.0);\n"
        "}\n";
    static const char *fs =
        "precision highp float;\n"
        "uniform sampler2D u_tex;\n"
        "uniform sampler2D u_tex2;\n"
        "uniform sampler2D u_tex3;\n"
        "uniform vec2 u_size;\n"
        "uniform float u_mode;\n"
        "uniform float u_flip;\n"
        "uniform float u_swizzle;\n"
        "uniform float u_premult;\n"
        "uniform float u_opaque;\n"
        "uniform float u_p0;\n"
        "uniform float u_p1;\n"
        "uniform float u_p2;\n"
        "uniform float u_p3;\n"
        "uniform float u_p4;\n"
        "uniform float u_p5;\n"
        "float filter_luma(vec3 c) {\n"
        "  return dot(c, vec3(0.2126, 0.7152, 0.0722));\n"
        "}\n"
        "float raw_mask_tap(vec2 uv) {\n"
        "  return texture2D(u_tex2, vec2(uv.x, 1.0 - uv.y)).r;\n"
        "}\n"
        "void main() {\n"
        "  vec2 uv = gl_FragCoord.xy / u_size;\n"
        "  if (u_flip > 0.5) uv.y = 1.0 - uv.y;\n"
        "  if (u_mode < 0.5) {\n"
        "    vec4 c = texture2D(u_tex, uv);\n"
        "    c.rgb = mix(c.rgb, c.bgr, u_swizzle);\n"
        "    c.a = mix(c.a, 1.0, u_opaque);\n"
        "    if (u_premult < 0.5) c.rgb *= c.a;\n"
        "    gl_FragColor = c;\n"
        "    return;\n"
        "  }\n"
        "  if (u_mode < 1.5) {\n"
        "    vec4 c = texture2D(u_tex, uv);\n"
        "    float a = c.a;\n"
        "    vec3 rgb = a > 0.0001 ? c.rgb / a : vec3(0.0);\n"
        "    rgb += vec3(u_p0 / 100.0);\n"
        "    float contrast = 1.0 + u_p1 / 100.0;\n"
        "    rgb = (rgb - vec3(0.5)) * contrast + vec3(0.5);\n"
        "    float luma = dot(rgb, vec3(0.2126, 0.7152, 0.0722));\n"
        "    rgb = mix(vec3(luma), rgb, u_p2 / 100.0);\n"
        "    float ang = radians(u_p3);\n"
        "    float ca = cos(ang);\n"
        "    float sa = sin(ang);\n"
        "    float y = dot(rgb, vec3(0.299, 0.587, 0.114));\n"
        "    float i = dot(rgb, vec3(0.596, -0.274, -0.322));\n"
        "    float q = dot(rgb, vec3(0.211, -0.523, 0.312));\n"
        "    float ri = i * ca - q * sa;\n"
        "    float rq = i * sa + q * ca;\n"
        "    rgb = vec3(y + 0.956 * ri + 0.621 * rq,\n"
        "               y - 0.272 * ri - 0.647 * rq,\n"
        "               y - 1.106 * ri + 1.703 * rq);\n"
        "    float gamma = max(u_p4, 0.0001);\n"
        "    rgb = pow(clamp(rgb, 0.0, 1.0), vec3(1.0 / gamma));\n"
        "    gl_FragColor = vec4(clamp(rgb, 0.0, 1.0) * a, a);\n"
        "    return;\n"
        "  }\n"
        "  if (u_mode < 2.5) {\n"
        "    vec4 c = texture2D(u_tex, uv);\n"
        "    float a = c.a;\n"
        "    vec3 rgb = a > 0.0001 ? c.rgb / a : vec3(0.0);\n"
        "    vec3 key = vec3(u_p0, u_p1, u_p2);\n"
        "    vec2 key_cc = vec2(-0.168736 * key.r - 0.331264 * key.g + 0.5 * key.b,\n"
        "                       0.5 * key.r - 0.418688 * key.g - 0.081312 * key.b);\n"
        "    vec2 cc = vec2(-0.168736 * rgb.r - 0.331264 * rgb.g + 0.5 * rgb.b,\n"
        "                   0.5 * rgb.r - 0.418688 * rgb.g - 0.081312 * rgb.b);\n"
        "    float dist = distance(cc, key_cc);\n"
        "    float threshold = u_p3 / 100.0 * 0.7;\n"
        "    float ramp = max(u_p4 / 100.0 * 0.5, 0.0001);\n"
        "    float key_factor = smoothstep(threshold, threshold + ramp, dist);\n"
        "    float spill = u_p5 / 100.0;\n"
        "    if (key.g >= key.r && key.g >= key.b) {\n"
        "      float limit = max(rgb.r, rgb.b);\n"
        "      rgb.g = mix(rgb.g, min(rgb.g, limit), spill);\n"
        "    } else if (key.b >= key.r && key.b >= key.g) {\n"
        "      float limit = max(rgb.r, rgb.g);\n"
        "      rgb.b = mix(rgb.b, min(rgb.b, limit), spill);\n"
        "    } else {\n"
        "      float limit = max(rgb.g, rgb.b);\n"
        "      rgb.r = mix(rgb.r, min(rgb.r, limit), spill);\n"
        "    }\n"
        "    float out_a = a * key_factor;\n"
        "    gl_FragColor = vec4(rgb * out_a, out_a);\n"
        "    return;\n"
        "  }\n"
        "  if (u_mode > 7.5) {\n"
        "    vec2 uv = gl_FragCoord.xy / u_size;\n"
        "    vec4 c = texture2D(u_tex, uv);\n"
        "    float m = texture2D(u_tex2, uv).r;\n"
        "    float soft = u_p0 / 100.0 * 0.5;\n"
        "    m = soft <= 0.0 ? step(0.5, m) : smoothstep(0.5 - soft, 0.5 + soft, m);\n"
        "    gl_FragColor = vec4(c.rgb * m, c.a * m);\n"
        "    return;\n"
        "  }\n"
        "  if (u_mode > 6.5) {\n"
        "    vec2 uv = gl_FragCoord.xy / u_size;\n"
        "    vec2 off = 1.0 / u_size;\n"
        "    float lc = filter_luma(texture2D(u_tex, uv).rgb);\n"
        "    float sum = raw_mask_tap(uv);\n"
        "    float wsum = 1.0;\n"
        "    for (int i = 0; i < 4; i++) {\n"
        "      vec2 d = vec2(0.0);\n"
        "      if (i == 0) d = vec2(off.x, 0.0);\n"
        "      else if (i == 1) d = vec2(-off.x, 0.0);\n"
        "      else if (i == 2) d = vec2(0.0, off.y);\n"
        "      else d = vec2(0.0, -off.y);\n"
        "      vec2 q = uv + d;\n"
        "      float dl = filter_luma(texture2D(u_tex, q).rgb) - lc;\n"
        "      float w = exp(-(dl * dl) / 0.0064);\n"
        "      sum += raw_mask_tap(q) * w;\n"
        "      wsum += w;\n"
        "    }\n"
        "    float guided = sum / wsum;\n"
        "    float prev = texture2D(u_tex3, uv).r;\n"
        "    float m = u_p1 > 0.5 ? guided : mix(prev, guided, clamp(u_p0, 0.0, 1.0));\n"
        "    gl_FragColor = vec4(m, 0.0, 0.0, 1.0);\n"
        "    return;\n"
        "  }\n"
        "  if (u_mode > 5.5) {\n"
        "    float a = texture2D(u_tex, uv).a * u_p3;\n"
        "    gl_FragColor = vec4(u_p0 * a, u_p1 * a, u_p2 * a, a);\n"
        "    return;\n"
        "  }\n"
        "  if (u_mode > 4.5) {\n"
        "    vec2 src_xy = vec2(u_p2, u_p3) + gl_FragCoord.xy;\n"
        "    gl_FragColor = texture2D(u_tex, src_xy / vec2(u_p0, u_p1));\n"
        "    return;\n"
        "  }\n"
        "  vec2 dir = u_mode < 3.5 ? vec2(1.0 / u_size.x, 0.0) : vec2(0.0, 1.0 / u_size.y);\n"
        "  float sigma = max(u_p0 * 0.5, 0.0);\n"
        "  if (sigma < 0.25) {\n"
        "    gl_FragColor = texture2D(u_tex, uv);\n"
        "    return;\n"
        "  }\n"
        "  float step_px = max(1.0, sigma * 3.0 / 16.0);\n"
        "  vec2 step_uv = dir * step_px;\n"
        "  float inv = 1.0 / (2.0 * sigma * sigma);\n"
        "  vec4 sum = texture2D(u_tex, uv);\n"
        "  float wsum = 1.0;\n"
        "  for (int i = 1; i <= 16; i++) {\n"
        "    float d = float(i) * step_px;\n"
        "    float w = exp(-d * d * inv);\n"
        "    sum += (texture2D(u_tex, uv + step_uv * float(i)) +\n"
        "            texture2D(u_tex, uv - step_uv * float(i))) * w;\n"
        "    wsum += 2.0 * w;\n"
        "  }\n"
        "  gl_FragColor = sum / wsum;\n"
        "}\n";
    GLuint v = compile_shader(GL_VERTEX_SHADER, vs);
    if (!v)
        return 0;
    GLuint f = compile_shader(GL_FRAGMENT_SHADER, fs);
    if (!f) {
        glDeleteShader(v);
        return 0;
    }
    gl->filter_prog = glCreateProgram();
    glAttachShader(gl->filter_prog, v);
    glAttachShader(gl->filter_prog, f);
    glLinkProgram(gl->filter_prog);
    glDeleteShader(v);
    glDeleteShader(f);
    GLint ok = 0;
    glGetProgramiv(gl->filter_prog, GL_LINK_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetProgramInfoLog(gl->filter_prog, sizeof(log), NULL, log);
        set_error("filter shader link failed: %s", log);
        glDeleteProgram(gl->filter_prog);
        gl->filter_prog = 0;
        return 0;
    }
    gl->filter_a_pos = glGetAttribLocation(gl->filter_prog, "a_pos");
    gl->filter_u_tex = glGetUniformLocation(gl->filter_prog, "u_tex");
    gl->filter_u_tex2 = glGetUniformLocation(gl->filter_prog, "u_tex2");
    gl->filter_u_tex3 = glGetUniformLocation(gl->filter_prog, "u_tex3");
    gl->filter_u_size = glGetUniformLocation(gl->filter_prog, "u_size");
    gl->filter_u_mode = glGetUniformLocation(gl->filter_prog, "u_mode");
    gl->filter_u_flip = glGetUniformLocation(gl->filter_prog, "u_flip");
    gl->filter_u_swizzle = glGetUniformLocation(gl->filter_prog, "u_swizzle");
    gl->filter_u_premult = glGetUniformLocation(gl->filter_prog, "u_premult");
    gl->filter_u_opaque = glGetUniformLocation(gl->filter_prog, "u_opaque");
    gl->filter_u_p0 = glGetUniformLocation(gl->filter_prog, "u_p0");
    gl->filter_u_p1 = glGetUniformLocation(gl->filter_prog, "u_p1");
    gl->filter_u_p2 = glGetUniformLocation(gl->filter_prog, "u_p2");
    gl->filter_u_p3 = glGetUniformLocation(gl->filter_prog, "u_p3");
    gl->filter_u_p4 = glGetUniformLocation(gl->filter_prog, "u_p4");
    gl->filter_u_p5 = glGetUniformLocation(gl->filter_prog, "u_p5");
    return 1;
}

static int init_yuv_shader(CamerinoGL *gl)
{
    static const char *vs =
        "attribute vec2 a_pos;\n"
        "void main() {\n"
        "  gl_Position = vec4(a_pos, 0.0, 1.0);\n"
        "}\n";
    static const char *fs =
        "precision highp float;\n"
        "uniform sampler2D u_tex;\n"
        "uniform vec2 u_src_size;\n"
        "uniform int u_plane;\n"
        "uniform float u_kr;\n"
        "uniform float u_kb;\n"
        "uniform float u_full_range;\n"
        "vec3 sample_tex(vec2 source_xy) {\n"
        "  return texture2D(u_tex, vec2(source_xy.x / u_src_size.x, 1.0 - source_xy.y / u_src_size.y)).rgb;\n"
        "}\n"
        "vec3 rgb_to_yuv(vec3 rgb) {\n"
        "  float kg = 1.0 - u_kr - u_kb;\n"
        "  float y = u_kr * rgb.r + kg * rgb.g + u_kb * rgb.b;\n"
        "  float cb = (rgb.b - y) / (2.0 * (1.0 - u_kb));\n"
        "  float cr = (rgb.r - y) / (2.0 * (1.0 - u_kr));\n"
        "  if (u_full_range > 0.5) {\n"
        "    return vec3(y, 0.5 + cb, 0.5 + cr);\n"
        "  }\n"
        "  return vec3((16.0 + 219.0 * y) / 255.0,\n"
        "              (128.0 + 224.0 * cb) / 255.0,\n"
        "              (128.0 + 224.0 * cr) / 255.0);\n"
        "}\n"
        "void main() {\n"
        "  float px_size = (u_plane == 0) ? 1.0 : 2.0;\n"
        "  vec2 out_pos = gl_FragCoord.xy * px_size;\n"
        "  vec3 rgb = sample_tex(out_pos);\n"
        "  vec3 yuv = clamp(rgb_to_yuv(rgb), 0.0, 1.0);\n"
        "  if (u_plane == 0) {\n"
        "    gl_FragColor = vec4(yuv.x, 0.0, 0.0, 1.0);\n"
        "  } else if (u_plane == 1) {\n"
        "    gl_FragColor = vec4(yuv.y, yuv.z, 0.0, 1.0);\n"
        "  } else if (u_plane == 2) {\n"
        "    gl_FragColor = vec4(yuv.y, 0.0, 0.0, 1.0);\n"
        "  } else {\n"
        "    gl_FragColor = vec4(yuv.z, 0.0, 0.0, 1.0);\n"
        "  }\n"
        "}\n";
    GLuint v = compile_shader(GL_VERTEX_SHADER, vs);
    if (!v)
        return 0;
    GLuint f = compile_shader(GL_FRAGMENT_SHADER, fs);
    if (!f) {
        glDeleteShader(v);
        return 0;
    }
    gl->yuv_prog = glCreateProgram();
    glAttachShader(gl->yuv_prog, v);
    glAttachShader(gl->yuv_prog, f);
    glLinkProgram(gl->yuv_prog);
    glDeleteShader(v);
    glDeleteShader(f);
    GLint ok = 0;
    glGetProgramiv(gl->yuv_prog, GL_LINK_STATUS, &ok);
    if (!ok) {
        char log[512];
        glGetProgramInfoLog(gl->yuv_prog, sizeof(log), NULL, log);
        set_error("yuv shader link failed: %s", log);
        glDeleteProgram(gl->yuv_prog);
        gl->yuv_prog = 0;
        return 0;
    }
    gl->yuv_a_pos = glGetAttribLocation(gl->yuv_prog, "a_pos");
    gl->yuv_u_tex = glGetUniformLocation(gl->yuv_prog, "u_tex");
    gl->yuv_u_src_size = glGetUniformLocation(gl->yuv_prog, "u_src_size");
    gl->yuv_u_plane = glGetUniformLocation(gl->yuv_prog, "u_plane");
    gl->yuv_u_kr = glGetUniformLocation(gl->yuv_prog, "u_kr");
    gl->yuv_u_kb = glGetUniformLocation(gl->yuv_prog, "u_kb");
    gl->yuv_u_full_range = glGetUniformLocation(gl->yuv_prog, "u_full_range");
    return 1;
}

CamerinoGL *camerino_gl_create(const char *render_node)
{
    g_error[0] = '\0';
    CamerinoGL *gl = calloc(1, sizeof(*gl));
    if (!gl) {
        set_error("out of memory");
        return NULL;
    }
    gl->drm_fd = -1;
    gl->egl = EGL_NO_DISPLAY;
    snprintf(gl->card, sizeof(gl->card), "%s", "/dev/dri/card2");
    snprintf(gl->render, sizeof(gl->render), "%s", render_node);

    PFNEGLGETPLATFORMDISPLAYEXTPROC get_platform_display =
        (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress("eglGetPlatformDisplayEXT");
    PFNEGLQUERYDEVICESEXTPROC query_devices =
        (PFNEGLQUERYDEVICESEXTPROC)eglGetProcAddress("eglQueryDevicesEXT");
    PFNEGLQUERYDEVICESTRINGEXTPROC query_device_string =
        (PFNEGLQUERYDEVICESTRINGEXTPROC)eglGetProcAddress("eglQueryDeviceStringEXT");
    EGLDeviceEXT chosen_device = EGL_NO_DEVICE_EXT;
    if (get_platform_display && query_devices && query_device_string) {
        EGLDeviceEXT devices[16];
        EGLint num_devices = 0;
        if (query_devices(16, devices, &num_devices)) {
            for (EGLint i = 0; i < num_devices; i++) {
                const char *rn = query_device_string(devices[i], EGL_DRM_RENDER_NODE_FILE_EXT);
                if (!rn)
                    continue;
                if (strcmp(rn, render_node) == 0) {
                    chosen_device = devices[i];
                    break;
                }
            }
            if (chosen_device != EGL_NO_DEVICE_EXT) {
                gl->egl = get_platform_display(EGL_PLATFORM_DEVICE_EXT, chosen_device, NULL);
            }
        }
    }
    if (gl->egl == EGL_NO_DISPLAY) {
        gl->drm_fd = open(render_node, O_RDWR | O_CLOEXEC);
        if (gl->drm_fd < 0) {
            set_error("failed to open render node %s", render_node);
            free(gl);
            return NULL;
        }
        gl->gbm = gbm_create_device(gl->drm_fd);
        if (!gl->gbm) {
            set_error("gbm_create_device failed");
            close(gl->drm_fd);
            free(gl);
            return NULL;
        }
        if (get_platform_display)
            gl->egl = get_platform_display(EGL_PLATFORM_GBM_KHR, gl->gbm, NULL);
        if (gl->egl == EGL_NO_DISPLAY)
            gl->egl = eglGetDisplay((EGLNativeDisplayType)gl->gbm);
    }
    EGLint major = 0, minor = 0;
    if (gl->egl == EGL_NO_DISPLAY || !eglInitialize(gl->egl, &major, &minor)) {
        set_error("eglInitialize failed (0x%x)", eglGetError());
        if (gl->gbm)
            gbm_device_destroy(gl->gbm);
        if (gl->drm_fd >= 0)
            close(gl->drm_fd);
        free(gl);
        return NULL;
    }
    PFNEGLQUERYDISPLAYATTRIBEXTPROC query_display_attr =
        (PFNEGLQUERYDISPLAYATTRIBEXTPROC)eglGetProcAddress("eglQueryDisplayAttribEXT");
    EGLDeviceEXT dev = chosen_device;
    if (query_display_attr) {
        EGLDeviceEXT attr_dev = EGL_NO_DEVICE_EXT;
        if (query_display_attr(gl->egl, EGL_DEVICE_EXT, (EGLAttrib *)&attr_dev) && attr_dev != EGL_NO_DEVICE_EXT)
            dev = attr_dev;
    }
    if (dev != EGL_NO_DEVICE_EXT && query_device_string) {
        const char *card = query_device_string(dev, EGL_DRM_DEVICE_FILE_EXT);
        const char *render = query_device_string(dev, EGL_DRM_RENDER_NODE_FILE_EXT);
        if (card)
            snprintf(gl->card, sizeof(gl->card), "%s", card);
        if (render)
            snprintf(gl->render, sizeof(gl->render), "%s", render);
    }
    eglBindAPI(EGL_OPENGL_ES_API);
    EGLint cfg_attr[] = {
        EGL_SURFACE_TYPE, EGL_PBUFFER_BIT,
        EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
        EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
        EGL_NONE
    };
    EGLint ncfg = 0;
    if (!eglChooseConfig(gl->egl, cfg_attr, &gl->cfg, 1, &ncfg) || ncfg == 0) {
        set_error("eglChooseConfig failed (0x%x)", eglGetError());
        camerino_gl_destroy(gl);
        return NULL;
    }
    EGLint ctx_attr[] = { EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE };
    gl->ctx = eglCreateContext(gl->egl, gl->cfg, EGL_NO_CONTEXT, ctx_attr);
    if (gl->ctx == EGL_NO_CONTEXT) {
        set_error("eglCreateContext failed (0x%x)", eglGetError());
        camerino_gl_destroy(gl);
        return NULL;
    }
    if (!eglMakeCurrent(gl->egl, EGL_NO_SURFACE, EGL_NO_SURFACE, gl->ctx)) {
        set_error("eglMakeCurrent failed (0x%x)", eglGetError());
        camerino_gl_destroy(gl);
        return NULL;
    }
    gl->image_target = (PFNGLIMAGE2D)eglGetProcAddress("glEGLImageTargetTexture2DOES");
    gl->create_image = (PFNEGLCREATEIMAGEKHRPROC)eglGetProcAddress("eglCreateImageKHR");
    gl->destroy_image = (PFNEGLDESTROYIMAGEKHRPROC)eglGetProcAddress("eglDestroyImageKHR");
    gl->query_dmabuf_modifiers =
        (PFNEGLQUERYDMABUFMODIFIERSEXTPROC)eglGetProcAddress("eglQueryDmaBufModifiersEXT");
    gl->export_dmabuf_query =
        (PFNEGLEXPORTDMABUFIMAGEQUERYMESAPROC)eglGetProcAddress("eglExportDMABUFImageQueryMESA");
    gl->export_dmabuf_image =
        (PFNEGLEXPORTDMABUFIMAGEMESAPROC)eglGetProcAddress("eglExportDMABUFImageMESA");
    gl->map_buffer_range =
        (CAMPFNGLMAPBUFFERRANGE)eglGetProcAddress("glMapBufferRange");
    gl->unmap_buffer = (CAMPFNGLUNMAPBUFFER)eglGetProcAddress("glUnmapBuffer");
    gl->fence_sync = (CAMPFNGLFENCESYNC)eglGetProcAddress("glFenceSync");
    gl->client_wait_sync =
        (CAMPFNGLCLIENTWAITSYNC)eglGetProcAddress("glClientWaitSync");
    gl->delete_sync = (CAMPFNGLDELETESYNC)eglGetProcAddress("glDeleteSync");
    gl->async_readback = gl->map_buffer_range && gl->unmap_buffer && gl->fence_sync &&
                         gl->client_wait_sync && gl->delete_sync;
    if (!init_shader(gl) || !init_yuv_shader(gl) || !init_shape_shader(gl) ||
        !init_shadow_shader(gl) || !init_filter_shader(gl)) {
        camerino_gl_destroy(gl);
        return NULL;
    }
    glDisable(GL_DEPTH_TEST);
    glDisable(GL_CULL_FACE);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    return gl;
}

void camerino_gl_destroy(CamerinoGL *gl)
{
    if (!gl)
        return;
    if (gl->egl != EGL_NO_DISPLAY && gl->ctx != EGL_NO_CONTEXT) {
        eglMakeCurrent(gl->egl, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
        eglDestroyContext(gl->egl, gl->ctx);
    }
    if (gl->egl != EGL_NO_DISPLAY)
        eglTerminate(gl->egl);
    if (gl->gbm)
        gbm_device_destroy(gl->gbm);
    if (gl->drm_fd >= 0)
        close(gl->drm_fd);
    free(gl);
}

int camerino_gl_make_current(CamerinoGL *gl)
{
    if (!gl || gl->ctx == EGL_NO_CONTEXT)
        return 0;
    if (!eglMakeCurrent(gl->egl, EGL_NO_SURFACE, EGL_NO_SURFACE, gl->ctx)) {
        set_error("eglMakeCurrent failed (0x%x)", eglGetError());
        return 0;
    }
    return 1;
}

void *camerino_gl_egl_display(CamerinoGL *gl)
{
    return gl ? (void *)gl->egl : NULL;
}

const char *camerino_gl_drm_card(CamerinoGL *gl)
{
    return gl ? gl->card : "";
}

const char *camerino_gl_drm_render_node(CamerinoGL *gl)
{
    return gl ? gl->render : "";
}

static void target_format_params(int format_kind, GLenum *internal_format, GLenum *format, int *channels)
{
    switch (format_kind) {
    case CAM_TARGET_R8:
        *internal_format = GL_R8;
        *format = GL_RED;
        *channels = 1;
        break;
    case CAM_TARGET_RG8:
        *internal_format = GL_RG8;
        *format = GL_RG;
        *channels = 2;
        break;
    case CAM_TARGET_RGB8:
        *internal_format = GL_RGB8;
        *format = GL_RGB;
        *channels = 3;
        break;
    default:
        *internal_format = GL_RGBA;
        *format = GL_RGBA;
        *channels = 4;
        break;
    }
}

static void create_target_storage(CamerinoTarget *t, int w, int h)
{
    glGenTextures(1, &t->tex);
    glBindTexture(GL_TEXTURE_2D, t->tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glTexImage2D(GL_TEXTURE_2D, 0, t->internal_format, w, h, 0, t->format, GL_UNSIGNED_BYTE, NULL);
    glGenFramebuffers(1, &t->fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, t->fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, t->tex, 0);
    t->w = w;
    t->h = h;
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
}

CamerinoTarget *camerino_gl_target_new_format(CamerinoGL *gl, int w, int h, int format_kind)
{
    if (!gl)
        return NULL;
    if (w < 1) w = 1;
    if (h < 1) h = 1;
    CamerinoTarget *t = calloc(1, sizeof(*t));
    if (!t)
        return NULL;
    target_format_params(format_kind, &t->internal_format, &t->format, &t->channels);
    create_target_storage(t, w, h);
    glBindFramebuffer(GL_FRAMEBUFFER, t->fbo);
    GLenum status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    if (status != GL_FRAMEBUFFER_COMPLETE) {
        set_error("target framebuffer incomplete: 0x%x", status);
        glDeleteFramebuffers(1, &t->fbo);
        glDeleteTextures(1, &t->tex);
        free(t);
        return NULL;
    }
    return t;
}

CamerinoTarget *camerino_gl_target_new(CamerinoGL *gl, int w, int h)
{
    return camerino_gl_target_new_format(gl, w, h, CAM_TARGET_RGBA8);
}

void camerino_gl_target_destroy(CamerinoGL *gl, CamerinoTarget *t)
{
    if (!t)
        return;
    (void)gl;
    glDeleteFramebuffers(1, &t->fbo);
    glDeleteTextures(1, &t->tex);
    free(t);
}

void camerino_gl_target_resize(CamerinoGL *gl, CamerinoTarget *t, int w, int h)
{
    if (!t || (t->w == w && t->h == h))
        return;
    if (w < 1) w = 1;
    if (h < 1) h = 1;
    (void)gl;
    glBindTexture(GL_TEXTURE_2D, t->tex);
    glTexImage2D(GL_TEXTURE_2D, 0, t->internal_format, w, h, 0, t->format, GL_UNSIGNED_BYTE, NULL);
    t->w = w;
    t->h = h;
}

uint32_t camerino_gl_target_texture(CamerinoTarget *t)
{
    return t ? t->tex : 0;
}

int camerino_gl_target_width(CamerinoTarget *t)
{
    return t ? t->w : 0;
}

int camerino_gl_target_height(CamerinoTarget *t)
{
    return t ? t->h : 0;
}

void camerino_gl_bind_target(CamerinoGL *gl, CamerinoTarget *t)
{
    (void)gl;
    if (!t) {
        glBindFramebuffer(GL_FRAMEBUFFER, 0);
        return;
    }
    glBindFramebuffer(GL_FRAMEBUFFER, t->fbo);
    glViewport(0, 0, t->w, t->h);
}

void camerino_gl_clear(CamerinoGL *gl, float r, float g, float b, float a)
{
    (void)gl;
    glDisable(GL_BLEND);
    glClearColor(r, g, b, a);
    glClear(GL_COLOR_BUFFER_BIT);
}

static void rotation_cos_sin(float deg, float *c, float *s)
{
    if (!isfinite(deg) || deg == 0.0f) {
        *c = 1.0f;
        *s = 0.0f;
        return;
    }
    float rad = deg * 0.017453292519943295f;
    *c = cosf(rad);
    *s = sinf(rad);
}

static void rotate_canvas_point(float x, float y, float px, float py,
                                float c, float s, float *ox, float *oy)
{
    if ((c == 1.0f && s == 0.0f) || !isfinite(px) || !isfinite(py) ||
        !isfinite(x) || !isfinite(y)) {
        *ox = x;
        *oy = y;
        return;
    }
    float dx = x - px;
    float dy = y - py;
    *ox = px + dx * c - dy * s;
    *oy = py + dx * s + dy * c;
}

static void draw_quad(CamerinoGL *gl, CamerinoTarget *target,
                      uint32_t texture, float tex_w, float tex_h,
                      float x, float y, float w, float h, float corner_radius,
                      float crop_l, float crop_t, float crop_r, float crop_b,
                      float opacity, float swizzle, float premult, float opaque, int flip,
                      int copy, int mirror_h, int mirror_v, float scale, int scale_filter,
                      float rot_deg, float rot_pivot_x, float rot_pivot_y,
                      int mask_mode, float mask_x, float mask_y, float mask_w, float mask_h,
                      float mask_radius, float mask_rot_deg,
                      float mask_pivot_x, float mask_pivot_y)
{
    if (!target || target->w <= 0 || target->h <= 0)
        return;
    if (tex_w <= 0.0f || tex_h <= 0.0f)
        return;
    float radius = (isfinite(corner_radius) && corner_radius > 0.0f) ? corner_radius : 0.0f;
    float tw = (float)target->w;
    float th = (float)target->h;

    float sx0 = crop_l;
    float sy0 = crop_t;
    float sx1 = tex_w - crop_r;
    float sy1 = tex_h - crop_b;
    if (sx1 <= sx0) sx1 = sx0 + 1.0f;
    if (sy1 <= sy0) sy1 = sy0 + 1.0f;
    float mid_x = (sx0 + sx1) * 0.5f;
    float mid_y = (sy0 + sy1) * 0.5f;
    float clamp_min_x = (sx0 + 0.5f < mid_x) ? sx0 + 0.5f : mid_x;
    float clamp_max_x = (sx1 - 0.5f > mid_x) ? sx1 - 0.5f : mid_x;
    float clamp_min_y = (sy0 + 0.5f < mid_y) ? sy0 + 0.5f : mid_y;
    float clamp_max_y = (sy1 - 0.5f > mid_y) ? sy1 - 0.5f : mid_y;
    float dest_w = w * scale;
    float dest_h = h * scale;
    if (dest_w < 0.0f) dest_w = -dest_w;
    if (dest_h < 0.0f) dest_h = -dest_h;
    float footprint_x = dest_w > 0.0f ? (sx1 - sx0) / dest_w : 1.0f;
    float footprint_y = dest_h > 0.0f ? (sy1 - sy0) / dest_h : 1.0f;
    if (scale_filter < CAM_SCALE_NEAREST || scale_filter > CAM_SCALE_BICUBIC)
        scale_filter = CAM_SCALE_BILINEAR;
    float u0 = sx0 / tex_w;
    float u1 = sx1 / tex_w;
    float v_top = flip ? 1.0f - (sy0 / tex_h) : (sy0 / tex_h);
    float v_bot = flip ? 1.0f - (sy1 / tex_h) : (sy1 / tex_h);
    if (mirror_h) {
        float tmp = u0;
        u0 = u1;
        u1 = tmp;
    }
    if (mirror_v) {
        float tmp = v_top;
        v_top = v_bot;
        v_bot = tmp;
    }

    float px[4] = {x, x + w, x, x + w};
    float py[4] = {y, y, y + h, y + h};
    float uu[4] = {u0, u1, u0, u1};
    float vv[4] = {v_top, v_top, v_bot, v_bot};
    float rc, rs;
    rotation_cos_sin(rot_deg, &rc, &rs);
    float verts[24];
    for (int i = 0; i < 4; i++) {
        float rx, ry;
        rotate_canvas_point(px[i], py[i], rot_pivot_x, rot_pivot_y, rc, rs, &rx, &ry);
        float sx = rx * scale;
        float sy = ry * scale;
        verts[i * 6 + 0] = sx / tw * 2.0f - 1.0f;
        verts[i * 6 + 1] = 1.0f - sy / th * 2.0f;
        verts[i * 6 + 2] = uu[i];
        verts[i * 6 + 3] = vv[i];
        verts[i * 6 + 4] = px[i];
        verts[i * 6 + 5] = py[i];
    }

    glUseProgram(gl->prog);
    glBindBuffer(GL_ARRAY_BUFFER, gl->vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof(verts), verts, GL_STREAM_DRAW);
    glEnableVertexAttribArray((GLuint)gl->a_pos);
    glEnableVertexAttribArray((GLuint)gl->a_uv);
    glEnableVertexAttribArray((GLuint)gl->a_canvas);
    glVertexAttribPointer((GLuint)gl->a_pos, 2, GL_FLOAT, GL_FALSE, 6 * sizeof(float), (void *)0);
    glVertexAttribPointer((GLuint)gl->a_uv, 2, GL_FLOAT, GL_FALSE, 6 * sizeof(float), (void *)(2 * sizeof(float)));
    glVertexAttribPointer((GLuint)gl->a_canvas, 2, GL_FLOAT, GL_FALSE, 6 * sizeof(float), (void *)(4 * sizeof(float)));

    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, texture);
    GLenum sample_filter = (scale_filter == CAM_SCALE_NEAREST) ? GL_NEAREST : GL_LINEAR;
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, sample_filter);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, sample_filter);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glUniform1i(gl->u_tex, 0);
    glUniform2f(gl->u_tex_size, tex_w, tex_h);
    glUniform2f(gl->u_crop_min, clamp_min_x, clamp_min_y);
    glUniform2f(gl->u_crop_max, clamp_max_x, clamp_max_y);
    glUniform2f(gl->u_footprint, footprint_x, footprint_y);
    glUniform1i(gl->u_filter, scale_filter);
    glUniform2f(gl->u_rect_min, x, y);
    glUniform2f(gl->u_rect_size, w, h);
    glUniform1f(gl->u_radius, radius);
    glUniform1f(gl->u_corner_aa, 0.5f / (scale > 0.0f ? scale : 1.0f));
    float mc, ms;
    rotation_cos_sin(mask_rot_deg, &mc, &ms);
    glUniform1f(gl->u_mask_mode, mask_mode ? 1.0f : 0.0f);
    glUniform2f(gl->u_mask_pivot, mask_pivot_x, mask_pivot_y);
    glUniform2f(gl->u_mask_rot, mc, ms);
    glUniform2f(gl->u_mask_rect_min, mask_x, mask_y);
    glUniform2f(gl->u_mask_rect_size, mask_w, mask_h);
    glUniform1f(gl->u_mask_radius, mask_radius);
    glUniform1f(gl->u_swizzle, swizzle);
    glUniform1f(gl->u_opacity, opacity);
    glUniform1f(gl->u_premult, premult);
    glUniform1f(gl->u_opaque, opaque);

    if (copy) {
        glDisable(GL_BLEND);
    } else {
        glEnable(GL_BLEND);
        if (premult > 0.5f)
            glBlendFuncSeparate(GL_ONE, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
        else
            glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
    }
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
    glDisableVertexAttribArray((GLuint)gl->a_pos);
    glDisableVertexAttribArray((GLuint)gl->a_uv);
    glDisableVertexAttribArray((GLuint)gl->a_canvas);
    glDisable(GL_BLEND);
}

void camerino_gl_draw_texture_filtered_rotated(CamerinoGL *gl, CamerinoTarget *target,
                                               uint32_t texture, float tex_w, float tex_h,
                                               float x, float y, float w, float h,
                                               float corner_radius,
                                               float crop_l, float crop_t, float crop_r, float crop_b,
                                               float opacity, int flags, float scale, int scale_filter,
                                               float rot_deg, float rot_pivot_x, float rot_pivot_y)
{
    (void)gl;
    draw_quad(gl, target, texture, tex_w, tex_h, x, y, w, h, corner_radius,
              crop_l, crop_t, crop_r, crop_b,
              opacity,
              (flags & CAM_FLAG_SWIZZLE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_PREMULT) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_OPAQUE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_FLIP) ? 1 : 0,
              (flags & CAM_FLAG_COPY) ? 1 : 0,
              (flags & CAM_FLAG_MIRROR_H) ? 1 : 0,
              (flags & CAM_FLAG_MIRROR_V) ? 1 : 0,
              scale, scale_filter,
              rot_deg, rot_pivot_x, rot_pivot_y,
              0, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f);
}

void camerino_gl_draw_texture_filtered(CamerinoGL *gl, CamerinoTarget *target,
                                       uint32_t texture, float tex_w, float tex_h,
                                       float x, float y, float w, float h, float corner_radius,
                                       float crop_l, float crop_t, float crop_r, float crop_b,
                                       float opacity, int flags, float scale, int scale_filter)
{
    camerino_gl_draw_texture_filtered_rotated(gl, target, texture, tex_w, tex_h,
                                              x, y, w, h, corner_radius,
                                              crop_l, crop_t, crop_r, crop_b,
                                              opacity, flags, scale, scale_filter,
                                              0.0f, 0.0f, 0.0f);
}

static void draw_shape(CamerinoGL *gl, CamerinoTarget *target,
                       float x, float y, float w, float h, float radius,
                       float inner, float outer, int hollow,
                       float r, float g, float b, float a, float scale,
                       float rot_deg, float rot_pivot_x, float rot_pivot_y)
{
    if (!gl || !gl->shape_prog || !target || target->w <= 0 || target->h <= 0)
        return;
    if (!isfinite(x) || !isfinite(y) || !isfinite(w) || !isfinite(h) ||
        !isfinite(inner) || !isfinite(outer) || !isfinite(scale) || !isfinite(a))
        return;
    if (!(w > 0.0f) || !(h > 0.0f) || !(scale > 0.0f) || !(a > 0.0f))
        return;
    float corner = (isfinite(radius) && radius > 0.0f) ? radius : 0.0f;
    float max_corner = (w < h ? w : h) * 0.5f;
    if (corner > max_corner)
        corner = max_corner;
    float expand = outer > 0.0f ? outer : 0.0f;
    float qx = x - expand;
    float qy = y - expand;
    float qw = w + expand * 2.0f;
    float qh = h + expand * 2.0f;
    float tw = (float)target->w;
    float th = (float)target->h;
    float px[4] = {qx, qx + qw, qx, qx + qw};
    float py[4] = {qy, qy, qy + qh, qy + qh};
    float rc, rs;
    rotation_cos_sin(rot_deg, &rc, &rs);
    float verts[16];
    for (int i = 0; i < 4; i++) {
        float rx, ry;
        rotate_canvas_point(px[i], py[i], rot_pivot_x, rot_pivot_y, rc, rs, &rx, &ry);
        verts[i * 4 + 0] = rx * scale / tw * 2.0f - 1.0f;
        verts[i * 4 + 1] = 1.0f - ry * scale / th * 2.0f;
        verts[i * 4 + 2] = px[i];
        verts[i * 4 + 3] = py[i];
    }

    glUseProgram(gl->shape_prog);
    glBindBuffer(GL_ARRAY_BUFFER, gl->vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof(verts), verts, GL_STREAM_DRAW);
    glEnableVertexAttribArray((GLuint)gl->shape_a_pos);
    glEnableVertexAttribArray((GLuint)gl->shape_a_canvas);
    glVertexAttribPointer((GLuint)gl->shape_a_pos, 2, GL_FLOAT, GL_FALSE,
                          4 * sizeof(float), (void *)0);
    glVertexAttribPointer((GLuint)gl->shape_a_canvas, 2, GL_FLOAT, GL_FALSE,
                          4 * sizeof(float), (void *)(2 * sizeof(float)));
    glUniform2f(gl->shape_u_center, x + w * 0.5f, y + h * 0.5f);
    glUniform2f(gl->shape_u_half, w * 0.5f, h * 0.5f);
    glUniform4f(gl->shape_u_color, r, g, b, a);
    glUniform1f(gl->shape_u_inner, inner);
    glUniform1f(gl->shape_u_outer, outer);
    glUniform1f(gl->shape_u_hollow, hollow ? 1.0f : 0.0f);
    glUniform1f(gl->shape_u_aa, 0.5f / scale);
    glUniform1f(gl->shape_u_radius, corner);
    glEnable(GL_BLEND);
    glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA,
                        GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
    glDisableVertexAttribArray((GLuint)gl->shape_a_pos);
    glDisableVertexAttribArray((GLuint)gl->shape_a_canvas);
    glDisable(GL_BLEND);
}

void camerino_gl_draw_rect_rotated(CamerinoGL *gl, CamerinoTarget *target,
                                   float x, float y, float w, float h, float radius,
                                   float r, float g, float b, float a, float scale,
                                   float rot_deg, float rot_pivot_x, float rot_pivot_y)
{
    draw_shape(gl, target, x, y, w, h, radius, 0.0f, 0.0f, 0, r, g, b, a, scale,
               rot_deg, rot_pivot_x, rot_pivot_y);
}

void camerino_gl_draw_rect(CamerinoGL *gl, CamerinoTarget *target,
                           float x, float y, float w, float h, float radius,
                           float r, float g, float b, float a, float scale)
{
    camerino_gl_draw_rect_rotated(gl, target, x, y, w, h, radius, r, g, b, a, scale,
                                  0.0f, 0.0f, 0.0f);
}

void camerino_gl_draw_rect_stroke_rotated(CamerinoGL *gl, CamerinoTarget *target,
                                          float x, float y, float w, float h, float radius,
                                          float inner, float outer,
                                          float r, float g, float b, float a, float scale,
                                          float rot_deg, float rot_pivot_x, float rot_pivot_y)
{
    draw_shape(gl, target, x, y, w, h, radius, inner, outer, 1, r, g, b, a, scale,
               rot_deg, rot_pivot_x, rot_pivot_y);
}

void camerino_gl_draw_rect_stroke(CamerinoGL *gl, CamerinoTarget *target,
                                  float x, float y, float w, float h, float radius,
                                  float inner, float outer,
                                  float r, float g, float b, float a, float scale)
{
    camerino_gl_draw_rect_stroke_rotated(gl, target, x, y, w, h, radius, inner, outer,
                                         r, g, b, a, scale, 0.0f, 0.0f, 0.0f);
}

void camerino_gl_draw_shadow(CamerinoGL *gl, CamerinoTarget *target,
                             float x, float y, float w, float h, float radius,
                             int inner, float offset_x, float offset_y,
                             float blur, float spread,
                             float r, float g, float b, float a, float scale,
                             float rot_deg, float rot_pivot_x, float rot_pivot_y)
{
    if (!gl || !gl->shadow_prog || !target || target->w <= 0 || target->h <= 0)
        return;
    if (!isfinite(x) || !isfinite(y) || !isfinite(w) || !isfinite(h) ||
        !isfinite(radius) || !isfinite(scale) || !isfinite(a))
        return;
    if (!(w > 0.0f) || !(h > 0.0f) || !(scale > 0.0f) || !(a > 0.0f))
        return;
    if (!isfinite(offset_x))
        offset_x = 0.0f;
    if (!isfinite(offset_y))
        offset_y = 0.0f;
    if (!isfinite(blur) || blur < 0.0f)
        blur = 0.0f;
    if (!isfinite(spread))
        spread = 0.0f;
    float corner = (radius > 0.0f) ? radius : 0.0f;
    float max_corner = (w < h ? w : h) * 0.5f;
    if (corner > max_corner)
        corner = max_corner;
    float aa = 0.5f / scale;
    float half_w = w * 0.5f;
    float half_h = h * 0.5f;
    float cx = x + half_w;
    float cy = y + half_h;
    float qx, qy, qw, qh;
    if (inner) {
        float margin = aa * 2.0f + 0.5f;
        qx = x - margin;
        qy = y - margin;
        qw = w + margin * 2.0f;
        qh = h + margin * 2.0f;
    } else {
        float half_shape_w = half_w + spread;
        float half_shape_h = half_h + spread;
        if (half_shape_w <= 0.0f || half_shape_h <= 0.0f)
            return;
        float sigma = blur * 0.5f;
        float margin = (sigma > 0.0f ? sigma * 3.0f : aa) + aa * 2.0f + 0.5f;
        cx += offset_x;
        cy += offset_y;
        qx = cx - half_shape_w - margin;
        qy = cy - half_shape_h - margin;
        qw = (half_shape_w + margin) * 2.0f;
        qh = (half_shape_h + margin) * 2.0f;
    }
    float tw = (float)target->w;
    float th = (float)target->h;
    float px[4] = {qx, qx + qw, qx, qx + qw};
    float py[4] = {qy, qy, qy + qh, qy + qh};
    float rc, rs;
    rotation_cos_sin(rot_deg, &rc, &rs);
    float verts[16];
    for (int i = 0; i < 4; i++) {
        float rx, ry;
        rotate_canvas_point(px[i], py[i], rot_pivot_x, rot_pivot_y, rc, rs, &rx, &ry);
        verts[i * 4 + 0] = rx * scale / tw * 2.0f - 1.0f;
        verts[i * 4 + 1] = 1.0f - ry * scale / th * 2.0f;
        verts[i * 4 + 2] = px[i];
        verts[i * 4 + 3] = py[i];
    }

    glUseProgram(gl->shadow_prog);
    glBindBuffer(GL_ARRAY_BUFFER, gl->vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof(verts), verts, GL_STREAM_DRAW);
    glEnableVertexAttribArray((GLuint)gl->shadow_a_pos);
    glEnableVertexAttribArray((GLuint)gl->shadow_a_canvas);
    glVertexAttribPointer((GLuint)gl->shadow_a_pos, 2, GL_FLOAT, GL_FALSE,
                          4 * sizeof(float), (void *)0);
    glVertexAttribPointer((GLuint)gl->shadow_a_canvas, 2, GL_FLOAT, GL_FALSE,
                          4 * sizeof(float), (void *)(2 * sizeof(float)));
    glUniform2f(gl->shadow_u_center, x + half_w, y + half_h);
    glUniform2f(gl->shadow_u_half, half_w, half_h);
    glUniform1f(gl->shadow_u_radius, corner);
    glUniform2f(gl->shadow_u_offset, offset_x, offset_y);
    glUniform1f(gl->shadow_u_blur, blur);
    glUniform1f(gl->shadow_u_spread, spread);
    glUniform1f(gl->shadow_u_inner, inner ? 1.0f : 0.0f);
    glUniform1f(gl->shadow_u_aa, aa);
    glUniform4f(gl->shadow_u_color, r, g, b, a);
    glEnable(GL_BLEND);
    glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA,
                        GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
    glDisableVertexAttribArray((GLuint)gl->shadow_a_pos);
    glDisableVertexAttribArray((GLuint)gl->shadow_a_canvas);
    glDisable(GL_BLEND);
}

void camerino_gl_draw_texture(CamerinoGL *gl, CamerinoTarget *target,
                              uint32_t texture, float tex_w, float tex_h,
                              float x, float y, float w, float h,
                              float crop_l, float crop_t, float crop_r, float crop_b,
                              float opacity, int flags, float scale)
{
    camerino_gl_draw_texture_filtered(gl, target, texture, tex_w, tex_h, x, y, w, h, 0.0f,
                                      crop_l, crop_t, crop_r, crop_b, opacity, flags, scale,
                                      CAM_SCALE_BILINEAR);
}

void camerino_gl_draw_target(CamerinoGL *gl, CamerinoTarget *target, CamerinoTarget *source,
                             float x, float y, float w, float h, float opacity, float scale)
{
    if (!source)
        return;
    draw_quad(gl, target, source->tex, (float)source->w, (float)source->h,
              x, y, w, h, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, opacity,
              0.0f, 0.0f, 1.0f, 1, 0, 0, 0, scale, CAM_SCALE_BILINEAR,
              0.0f, 0.0f, 0.0f,
              0, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f);
}

void camerino_gl_draw_target_ex_filtered_rotated(CamerinoGL *gl, CamerinoTarget *target,
                                                 CamerinoTarget *source,
                                                 float x, float y, float w, float h,
                                                 float corner_radius,
                                                 float crop_l, float crop_t, float crop_r,
                                                 float crop_b,
                                                 float opacity, int flags, float scale,
                                                 int scale_filter,
                                                 float rot_deg, float rot_pivot_x,
                                                 float rot_pivot_y)
{
    if (!source)
        return;
    draw_quad(gl, target, source->tex, (float)source->w, (float)source->h,
              x, y, w, h, corner_radius, crop_l, crop_t, crop_r, crop_b, opacity,
              (flags & CAM_FLAG_SWIZZLE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_PREMULT) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_OPAQUE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_FLIP) ? 1 : 0,
              (flags & CAM_FLAG_COPY) ? 1 : 0,
              (flags & CAM_FLAG_MIRROR_H) ? 1 : 0,
              (flags & CAM_FLAG_MIRROR_V) ? 1 : 0,
              scale, scale_filter,
              rot_deg, rot_pivot_x, rot_pivot_y,
              0, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f);
}

void camerino_gl_draw_target_ex_filtered(CamerinoGL *gl, CamerinoTarget *target,
                                         CamerinoTarget *source,
                                         float x, float y, float w, float h, float corner_radius,
                                         float crop_l, float crop_t, float crop_r, float crop_b,
                                         float opacity, int flags, float scale, int scale_filter)
{
    camerino_gl_draw_target_ex_filtered_rotated(
        gl, target, source, x, y, w, h, corner_radius, crop_l, crop_t, crop_r, crop_b,
        opacity, flags, scale, scale_filter, 0.0f, 0.0f, 0.0f);
}

void camerino_gl_draw_target_masked(CamerinoGL *gl, CamerinoTarget *target,
                                    CamerinoTarget *source,
                                    float x, float y, float w, float h,
                                    float opacity, int flags, float scale,
                                    float mask_x, float mask_y, float mask_w, float mask_h,
                                    float mask_radius, float mask_pivot_x, float mask_pivot_y,
                                    float mask_rot_deg)
{
    if (!source)
        return;
    draw_quad(gl, target, source->tex, (float)source->w, (float)source->h,
              x, y, w, h, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, opacity,
              (flags & CAM_FLAG_SWIZZLE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_PREMULT) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_OPAQUE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_FLIP) ? 1 : 0,
              (flags & CAM_FLAG_COPY) ? 1 : 0,
              (flags & CAM_FLAG_MIRROR_H) ? 1 : 0,
              (flags & CAM_FLAG_MIRROR_V) ? 1 : 0,
              scale, CAM_SCALE_BILINEAR,
              0.0f, 0.0f, 0.0f,
              1, mask_x, mask_y, mask_w, mask_h, mask_radius, mask_rot_deg,
              mask_pivot_x, mask_pivot_y);
}

void camerino_gl_draw_target_ex(CamerinoGL *gl, CamerinoTarget *target, CamerinoTarget *source,
                                float x, float y, float w, float h,
                                float crop_l, float crop_t, float crop_r, float crop_b,
                                float opacity, int flags, float scale)
{
    camerino_gl_draw_target_ex_filtered(gl, target, source, x, y, w, h, 0.0f,
                                        crop_l, crop_t, crop_r, crop_b, opacity, flags, scale,
                                        CAM_SCALE_BILINEAR);
}

static void filter_pass_ex(CamerinoGL *gl, CamerinoTarget *dst, uint32_t texture,
                           uint32_t texture2, uint32_t texture3,
                           float mode, float flip, float swizzle, float premult, float opaque,
                           float p0, float p1, float p2, float p3, float p4, float p5)
{
    if (!gl || !gl->filter_prog || !dst || dst->w <= 0 || dst->h <= 0 || texture == 0)
        return;
    camerino_gl_bind_target(gl, dst);
    glDisable(GL_BLEND);
    glUseProgram(gl->filter_prog);
    float verts[8] = {
        -1.0f, -1.0f,
        1.0f, -1.0f,
        -1.0f, 1.0f,
        1.0f, 1.0f,
    };
    glBindBuffer(GL_ARRAY_BUFFER, gl->vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof(verts), verts, GL_STREAM_DRAW);
    glEnableVertexAttribArray((GLuint)gl->filter_a_pos);
    glVertexAttribPointer((GLuint)gl->filter_a_pos, 2, GL_FLOAT, GL_FALSE, 0, (void *)0);
    uint32_t textures[3] = {texture, texture2 ? texture2 : texture, texture3 ? texture3 : texture};
    for (int i = 0; i < 3; i++) {
        glActiveTexture(GL_TEXTURE0 + i);
        glBindTexture(GL_TEXTURE_2D, textures[i]);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    }
    glActiveTexture(GL_TEXTURE0);
    glUniform1i(gl->filter_u_tex, 0);
    glUniform1i(gl->filter_u_tex2, 1);
    glUniform1i(gl->filter_u_tex3, 2);
    glUniform2f(gl->filter_u_size, (float)dst->w, (float)dst->h);
    glUniform1f(gl->filter_u_mode, mode);
    glUniform1f(gl->filter_u_flip, flip);
    glUniform1f(gl->filter_u_swizzle, swizzle);
    glUniform1f(gl->filter_u_premult, premult);
    glUniform1f(gl->filter_u_opaque, opaque);
    glUniform1f(gl->filter_u_p0, p0);
    glUniform1f(gl->filter_u_p1, p1);
    glUniform1f(gl->filter_u_p2, p2);
    glUniform1f(gl->filter_u_p3, p3);
    glUniform1f(gl->filter_u_p4, p4);
    glUniform1f(gl->filter_u_p5, p5);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
    glDisableVertexAttribArray((GLuint)gl->filter_a_pos);
}

static void filter_pass(CamerinoGL *gl, CamerinoTarget *dst, uint32_t texture,
                        float mode, float flip, float swizzle, float premult, float opaque,
                        float p0, float p1, float p2, float p3, float p4, float p5)
{
    filter_pass_ex(gl, dst, texture, texture, texture, mode, flip, swizzle, premult, opaque,
                   p0, p1, p2, p3, p4, p5);
}

void camerino_gl_filter_normalize(CamerinoGL *gl, CamerinoTarget *dst,
                                  uint32_t texture, int flags)
{
    filter_pass(gl, dst, texture, 0.0f,
                (flags & CAM_FLAG_FLIP) ? 0.0f : 1.0f,
                (flags & CAM_FLAG_SWIZZLE) ? 1.0f : 0.0f,
                (flags & CAM_FLAG_PREMULT) ? 1.0f : 0.0f,
                (flags & CAM_FLAG_OPAQUE) ? 1.0f : 0.0f,
                0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f);
}

void camerino_gl_filter_copy_region(CamerinoGL *gl, CamerinoTarget *dst,
                                    uint32_t texture, float src_w, float src_h,
                                    float src_x, float src_y)
{
    filter_pass(gl, dst, texture, 5.0f, 0.0f, 0.0f, 0.0f, 0.0f,
                src_w, src_h, src_x, src_y, 0.0f, 0.0f);
}

void camerino_gl_filter_color_correction(CamerinoGL *gl, CamerinoTarget *dst,
                                         CamerinoTarget *src,
                                         float brightness, float contrast, float saturation,
                                         float hue, float gamma)
{
    if (!src)
        return;
    filter_pass(gl, dst, src->tex, 1.0f, 0.0f, 0.0f, 0.0f, 0.0f,
                brightness, contrast, saturation, hue, gamma, 0.0f);
}

void camerino_gl_filter_chroma_key(CamerinoGL *gl, CamerinoTarget *dst,
                                   CamerinoTarget *src,
                                   float key_r, float key_g, float key_b,
                                   float similarity, float smoothness, float spill)
{
    if (!src)
        return;
    filter_pass(gl, dst, src->tex, 2.0f, 0.0f, 0.0f, 0.0f, 0.0f,
                key_r, key_g, key_b, similarity, smoothness, spill);
}

void camerino_gl_filter_blur(CamerinoGL *gl, CamerinoTarget *dst,
                             CamerinoTarget *src, float radius, int vertical)
{
    if (!src)
        return;
    filter_pass(gl, dst, src->tex, vertical ? 4.0f : 3.0f, 0.0f, 0.0f, 0.0f, 0.0f,
                radius, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f);
}

void camerino_gl_filter_tint_alpha(CamerinoGL *gl, CamerinoTarget *dst,
                                   CamerinoTarget *src,
                                   float r, float g, float b, float a)
{
    if (!src)
        return;
    filter_pass(gl, dst, src->tex, 6.0f, 0.0f, 0.0f, 0.0f, 0.0f,
                r, g, b, a, 0.0f, 0.0f);
}

void camerino_gl_filter_mask_ema(CamerinoGL *gl, CamerinoTarget *dst,
                                 CamerinoTarget *src,
                                 uint32_t raw_mask, uint32_t prev_mask,
                                 float k, int reset)
{
    if (!gl || !dst || !src || raw_mask == 0 || prev_mask == 0)
        return;
    filter_pass_ex(gl, dst, src->tex, raw_mask, prev_mask, 7.0f,
                   0.0f, 0.0f, 0.0f, 0.0f, k, reset ? 1.0f : 0.0f,
                   0.0f, 0.0f, 0.0f, 0.0f);
}

void camerino_gl_filter_apply_mask(CamerinoGL *gl, CamerinoTarget *dst,
                                   CamerinoTarget *src, uint32_t mask_texture,
                                   float feather)
{
    if (!gl || !dst || !src || mask_texture == 0)
        return;
    filter_pass_ex(gl, dst, src->tex, mask_texture, mask_texture, 8.0f,
                   0.0f, 0.0f, 0.0f, 0.0f, feather, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f);
}

uint32_t camerino_gl_texture_create(CamerinoGL *gl, int w, int h, const void *pixels)
{
    (void)gl;
    GLuint tex = 0;
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_2D, tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
    return tex;
}

void camerino_gl_texture_update(CamerinoGL *gl, uint32_t texture, int w, int h, const void *pixels)
{
    (void)gl;
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
}

uint32_t camerino_gl_texture_create_r8(CamerinoGL *gl, int w, int h, const void *pixels)
{
    (void)gl;
    GLuint tex = 0;
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_2D, tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_R8, w, h, 0, GL_RED, GL_UNSIGNED_BYTE, pixels);
    return tex;
}

void camerino_gl_texture_update_r8(CamerinoGL *gl, uint32_t texture, int w, int h,
                                   const void *pixels)
{
    (void)gl;
    glBindTexture(GL_TEXTURE_2D, texture);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w, h, GL_RED, GL_UNSIGNED_BYTE, pixels);
}

void camerino_gl_texture_destroy(CamerinoGL *gl, uint32_t texture)
{
    (void)gl;
    if (texture)
        glDeleteTextures(1, &texture);
}

int camerino_gl_texture_bind_egl_image(CamerinoGL *gl, uint32_t texture, void *egl_image)
{
    if (!gl->image_target || !egl_image) {
        set_error("glEGLImageTargetTexture2DOES not available");
        return 0;
    }
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    gl->image_target(GL_TEXTURE_2D, (GLeglImageOES)egl_image);
    GLenum err = glGetError();
    if (err != GL_NO_ERROR) {
        set_error("glEGLImageTargetTexture2DOES failed: 0x%x", err);
        return 0;
    }
    return 1;
}

int camerino_gl_texture_update_dmabuf(CamerinoGL *gl, uint32_t texture, int w, int h,
                                      uint32_t fourcc, uint64_t modifier, int fd,
                                      int offset, int stride)
{
    if (!gl || !texture || fd < 0 || w <= 0 || h <= 0) {
        set_error("invalid dmabuf texture parameters");
        return 0;
    }
    if (!gl->create_image || !gl->destroy_image || !gl->image_target) {
        set_error("EGL dmabuf import is not available");
        return 0;
    }
    EGLint attrs[] = {
        EGL_WIDTH, w,
        EGL_HEIGHT, h,
        EGL_LINUX_DRM_FOURCC_EXT, (EGLint)fourcc,
        EGL_DMA_BUF_PLANE0_FD_EXT, fd,
        EGL_DMA_BUF_PLANE0_OFFSET_EXT, offset,
        EGL_DMA_BUF_PLANE0_PITCH_EXT, stride,
        EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, (EGLint)(uint32_t)(modifier & 0xffffffffu),
        EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, (EGLint)(uint32_t)(modifier >> 32),
        EGL_NONE
    };
    EGLImageKHR image = gl->create_image(gl->egl, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT,
                                         NULL, attrs);
    if (image == EGL_NO_IMAGE_KHR) {
        set_error("eglCreateImageKHR failed for dmabuf: 0x%x", eglGetError());
        return 0;
    }
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    gl->image_target(GL_TEXTURE_2D, (GLeglImageOES)image);
    GLenum err = glGetError();
    gl->destroy_image(gl->egl, image);
    if (err != GL_NO_ERROR) {
        set_error("glEGLImageTargetTexture2DOES failed for dmabuf: 0x%x", err);
        return 0;
    }
    return 1;
}

int camerino_gl_query_dmabuf_modifiers(CamerinoGL *gl, uint32_t fourcc,
                                       uint64_t *modifiers, int max_modifiers)
{
    if (!gl || !gl->query_dmabuf_modifiers || !modifiers || max_modifiers <= 0)
        return 0;
    EGLBoolean external_only[64];
    EGLint max = max_modifiers < 64 ? max_modifiers : 64;
    EGLint count = 0;
    if (!gl->query_dmabuf_modifiers(gl->egl, (EGLint)fourcc, max,
                                    (EGLuint64KHR *)modifiers, external_only, &count))
        return 0;
    return count > 0 ? (int)count : 0;
}

int camerino_gl_has_dmabuf_export(CamerinoGL *gl)
{
    return gl && gl->export_dmabuf_query && gl->export_dmabuf_image &&
           gl->create_image && gl->destroy_image;
}

int camerino_gl_target_export_dmabuf(CamerinoGL *gl, CamerinoTarget *target,
                                     uint32_t *out_fourcc, uint64_t *out_modifier,
                                     int *out_fd, int *out_stride, int *out_offset)
{
    if (!gl || !target || !out_fourcc || !out_modifier || !out_fd || !out_stride || !out_offset)
        return 0;
    *out_fourcc = 0;
    *out_modifier = 0;
    *out_fd = -1;
    *out_stride = 0;
    *out_offset = 0;
    if (!camerino_gl_has_dmabuf_export(gl)) {
        set_error("EGL_MESA_image_dma_buf_export is not available");
        return 0;
    }
    if (!eglMakeCurrent(gl->egl, EGL_NO_SURFACE, EGL_NO_SURFACE, gl->ctx)) {
        set_error("eglMakeCurrent failed before dmabuf export: 0x%x", eglGetError());
        return 0;
    }
    // Finish pending draws into the target before sharing its backing buffer
    // with another GPU context. The GUI renders steady Preview frames earlier
    // in the period, so this synchronization no longer sits on the commit path.
    glFinish();
    EGLint image_attrs[] = {
        EGL_GL_TEXTURE_LEVEL_KHR, 0,
        EGL_NONE
    };
    EGLImageKHR image = gl->create_image(gl->egl, gl->ctx, EGL_GL_TEXTURE_2D_KHR,
                                         (EGLClientBuffer)(uintptr_t)target->tex,
                                         image_attrs);
    if (image == EGL_NO_IMAGE_KHR) {
        set_error("eglCreateImageKHR failed for export: 0x%x", eglGetError());
        return 0;
    }
    EGLint fourcc = 0;
    EGLint num_planes = 0;
    EGLuint64KHR modifiers[4] = {0, 0, 0, 0};
    if (!gl->export_dmabuf_query(gl->egl, image, &fourcc, &num_planes, modifiers)) {
        set_error("eglExportDMABUFImageQueryMESA failed: 0x%x", eglGetError());
        gl->destroy_image(gl->egl, image);
        return 0;
    }
    if (num_planes != 1) {
        set_error("dmabuf export returned %d planes; only single-plane is supported",
                  (int)num_planes);
        gl->destroy_image(gl->egl, image);
        return 0;
    }
    int fds[4] = {-1, -1, -1, -1};
    EGLint strides[4] = {0, 0, 0, 0};
    EGLint offsets[4] = {0, 0, 0, 0};
    if (!gl->export_dmabuf_image(gl->egl, image, fds, strides, offsets)) {
        set_error("eglExportDMABUFImageMESA failed: 0x%x", eglGetError());
        gl->destroy_image(gl->egl, image);
        return 0;
    }
    gl->destroy_image(gl->egl, image);
    *out_fourcc = (uint32_t)fourcc;
    *out_modifier = (uint64_t)modifiers[0];
    *out_fd = fds[0];
    *out_stride = (int)strides[0];
    *out_offset = (int)offsets[0];
    return 1;
}

int camerino_gl_read_target(CamerinoGL *gl, CamerinoTarget *target, uint8_t *dst)
{
    if (!gl || !target || !dst)
        return 0;
    glBindFramebuffer(GL_FRAMEBUFFER, target->fbo);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    glReadPixels(0, 0, target->w, target->h, GL_RGBA, GL_UNSIGNED_BYTE, dst);
    GLenum err = glGetError();
    if (err != GL_NO_ERROR) {
        set_error("glReadPixels failed: 0x%x", err);
        return 0;
    }
    size_t row = (size_t)target->w * 4;
    uint8_t *tmp = malloc(row);
    if (!tmp) {
        set_error("out of memory");
        return 0;
    }
    for (int y = 0; y < target->h / 2; y++) {
        uint8_t *a = dst + (size_t)y * row;
        uint8_t *b = dst + (size_t)(target->h - 1 - y) * row;
        memcpy(tmp, a, row);
        memcpy(a, b, row);
        memcpy(b, tmp, row);
    }
    free(tmp);
    return 1;
}

static int draw_yuv_plane(CamerinoGL *gl, CamerinoTarget *dst, CamerinoTarget *src,
                          int plane, float kr, float kb, float full_range)
{
    if (!gl || !dst || !src)
        return 0;
    camerino_gl_bind_target(gl, dst);
    glDisable(GL_BLEND);
    glUseProgram(gl->yuv_prog);
    static const float verts[8] = {
        -1.0f, -1.0f, 1.0f, -1.0f, -1.0f, 1.0f, 1.0f, 1.0f
    };
    glBindBuffer(GL_ARRAY_BUFFER, gl->vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof(verts), verts, GL_STREAM_DRAW);
    glEnableVertexAttribArray((GLuint)gl->yuv_a_pos);
    glVertexAttribPointer((GLuint)gl->yuv_a_pos, 2, GL_FLOAT, GL_FALSE, 0, (void *)0);
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, src->tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glUniform1i(gl->yuv_u_tex, 0);
    glUniform2f(gl->yuv_u_src_size, (float)src->w, (float)src->h);
    glUniform1i(gl->yuv_u_plane, plane);
    glUniform1f(gl->yuv_u_kr, kr);
    glUniform1f(gl->yuv_u_kb, kb);
    glUniform1f(gl->yuv_u_full_range, full_range);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
    glDisableVertexAttribArray((GLuint)gl->yuv_a_pos);
    GLenum err = glGetError();
    if (err != GL_NO_ERROR) {
        set_error("yuv conversion draw failed: 0x%x", err);
        return 0;
    }
    return 1;
}

int camerino_gl_convert_yuv(CamerinoGL *gl, CamerinoTarget *src,
                            CamerinoTarget *y, CamerinoTarget *u,
                            int color_space, int color_range)
{
    if (!gl || !src || !y || !u || y->w < 2 || y->h < 2 || (y->w & 1) || (y->h & 1) ||
        u->w != y->w / 2 || u->h != y->h / 2)
        return 0;
    if (src->w != y->w || src->h != y->h) {
        set_error("yuv conversion requires a Canvas-sized source");
        return 0;
    }
    if (!gl->yuv_prog) {
        set_error("yuv shader program missing");
        return 0;
    }
    float kr = 0.2126f;
    float kb = 0.0722f;
    if (color_space == CAM_COLOR_SPACE_BT601) {
        kr = 0.299f;
        kb = 0.114f;
    }
    float full_range = color_range == CAM_COLOR_RANGE_FULL ? 1.0f : 0.0f;
    if (!draw_yuv_plane(gl, y, src, 0, kr, kb, full_range))
        return 0;
    if (!draw_yuv_plane(gl, u, src, 1, kr, kb, full_range))
        return 0;
    return 1;
}

int camerino_gl_read_plane(CamerinoGL *gl, CamerinoTarget *target, uint8_t *dst)
{
    if (!gl || !target || !dst)
        return 0;
    glBindFramebuffer(GL_FRAMEBUFFER, target->fbo);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    glReadPixels(0, 0, target->w, target->h, target->format, GL_UNSIGNED_BYTE, dst);
    GLenum err = glGetError();
    if (err != GL_NO_ERROR) {
        set_error("plane read failed: 0x%x", err);
        return 0;
    }
    return 1;
}

int camerino_gl_async_readback_supported(CamerinoGL *gl)
{
    return gl && gl->async_readback;
}

uint32_t camerino_gl_pbo_create(CamerinoGL *gl, int size)
{
    if (!gl || size <= 0)
        return 0;
    GLuint pbo = 0;
    glGenBuffers(1, &pbo);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, pbo);
    glBufferData(GL_PIXEL_PACK_BUFFER, (GLsizeiptr)size, NULL, GL_STREAM_READ);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    GLenum err = glGetError();
    if (err != GL_NO_ERROR || pbo == 0) {
        set_error("pbo create failed: 0x%x", err);
        if (pbo != 0)
            glDeleteBuffers(1, &pbo);
        return 0;
    }
    return (uint32_t)pbo;
}

void camerino_gl_pbo_destroy(CamerinoGL *gl, uint32_t pbo)
{
    (void)gl;
    if (pbo == 0)
        return;
    GLuint id = (GLuint)pbo;
    glDeleteBuffers(1, &id);
}

void *camerino_gl_read_planes_to_pbo(CamerinoGL *gl, CamerinoTarget *y,
                                      CamerinoTarget *u,
                                      uint32_t pbo, int frame_len)
{
    if (!gl || !y || !u || !gl->async_readback || pbo == 0 || frame_len <= 0)
        return NULL;
    while (glGetError() != GL_NO_ERROR) {
    }
    glBindBuffer(GL_PIXEL_PACK_BUFFER, pbo);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    CamerinoTarget *planes[2] = {y, u};
    int count = 2;
    int offset = 0;
    for (int i = 0; i < count; i++) {
        CamerinoTarget *t = planes[i];
        int bytes = t->w * t->h * t->channels;
        if (offset + bytes > frame_len) {
            glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
            set_error("pbo frame too small for planes");
            return NULL;
        }
        glBindFramebuffer(GL_FRAMEBUFFER, t->fbo);
        glReadPixels(0, 0, t->w, t->h, t->format, GL_UNSIGNED_BYTE,
                     (void *)(uintptr_t)offset);
        offset += bytes;
    }
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    GLenum err = glGetError();
    if (err != GL_NO_ERROR) {
        set_error("pbo plane read failed: 0x%x", err);
        return NULL;
    }
    void *sync = gl->fence_sync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
    if (!sync) {
        set_error("pbo fence failed");
        return NULL;
    }
    glFlush();
    return sync;
}

int camerino_gl_sync_ready(CamerinoGL *gl, void *sync, uint64_t timeout_ns)
{
    if (!gl || !sync || !gl->async_readback)
        return -1;
    GLenum status = gl->client_wait_sync(sync, GL_SYNC_FLUSH_COMMANDS_BIT, timeout_ns);
    if (status == GL_ALREADY_SIGNALED || status == GL_CONDITION_SATISFIED)
        return 1;
    if (status == GL_TIMEOUT_EXPIRED)
        return 0;
    set_error("pbo sync wait failed: 0x%x", status);
    return -1;
}

int camerino_gl_pbo_copy(CamerinoGL *gl, uint32_t pbo, int size, uint8_t *dst)
{
    if (!gl || !gl->async_readback || pbo == 0 || size <= 0 || !dst)
        return 0;
    glBindBuffer(GL_PIXEL_PACK_BUFFER, pbo);
    void *ptr = gl->map_buffer_range(GL_PIXEL_PACK_BUFFER, 0, (ptrdiff_t)size, GL_MAP_READ_BIT);
    if (!ptr) {
        glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
        set_error("pbo map failed: 0x%x", glGetError());
        return 0;
    }
    memcpy(dst, ptr, (size_t)size);
    GLboolean ok = gl->unmap_buffer(GL_PIXEL_PACK_BUFFER);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    GLenum err = glGetError();
    if (!ok || err != GL_NO_ERROR) {
        set_error("pbo unmap failed: 0x%x", err);
        return 0;
    }
    return 1;
}

void camerino_gl_sync_destroy(CamerinoGL *gl, void *sync)
{
    if (gl && gl->delete_sync && sync)
        gl->delete_sync(sync);
}
