#define _GNU_SOURCE
#include "gl_compositor.h"

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>
#include <fcntl.h>
#include <gbm.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

typedef void (*PFNGLIMAGE2D)(GLenum, GLeglImageOES);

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
    GLint u_tex;
    GLint u_swizzle;
    GLint u_opacity;
    GLint u_premult;
    GLint u_opaque;
    GLuint vbo;
    PFNGLIMAGE2D image_target;
    PFNEGLCREATEIMAGEKHRPROC create_image;
    PFNEGLDESTROYIMAGEKHRPROC destroy_image;
    PFNEGLQUERYDMABUFMODIFIERSEXTPROC query_dmabuf_modifiers;
    PFNEGLEXPORTDMABUFIMAGEQUERYMESAPROC export_dmabuf_query;
    PFNEGLEXPORTDMABUFIMAGEMESAPROC export_dmabuf_image;
};

struct CamerinoTarget {
    GLuint fbo;
    GLuint tex;
    int w;
    int h;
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

static int init_shader(CamerinoGL *gl)
{
    static const char *vs =
        "attribute vec2 a_pos;\n"
        "attribute vec2 a_uv;\n"
        "varying vec2 v_uv;\n"
        "void main() {\n"
        "  gl_Position = vec4(a_pos, 0.0, 1.0);\n"
        "  v_uv = a_uv;\n"
        "}\n";
    static const char *fs =
        "precision mediump float;\n"
        "uniform sampler2D u_tex;\n"
        "uniform float u_swizzle;\n"
        "uniform float u_opacity;\n"
        "uniform float u_premult;\n"
        "uniform float u_opaque;\n"
        "varying vec2 v_uv;\n"
        "void main() {\n"
        "  vec4 c = texture2D(u_tex, v_uv);\n"
        "  c.rgb = mix(c.rgb, c.bgr, u_swizzle);\n"
        "  c.a = mix(c.a, 1.0, u_opaque);\n"
        "  c.a *= u_opacity;\n"
        "  if (u_premult > 0.5) c.rgb *= u_opacity;\n"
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
    gl->u_tex = glGetUniformLocation(gl->prog, "u_tex");
    gl->u_swizzle = glGetUniformLocation(gl->prog, "u_swizzle");
    gl->u_opacity = glGetUniformLocation(gl->prog, "u_opacity");
    gl->u_premult = glGetUniformLocation(gl->prog, "u_premult");
    gl->u_opaque = glGetUniformLocation(gl->prog, "u_opaque");
    glGenBuffers(1, &gl->vbo);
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
    if (!init_shader(gl)) {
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

static void create_target_storage(CamerinoGL *gl, CamerinoTarget *t, int w, int h)
{
    (void)gl;
    glGenTextures(1, &t->tex);
    glBindTexture(GL_TEXTURE_2D, t->tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    glGenFramebuffers(1, &t->fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, t->fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, t->tex, 0);
    t->w = w;
    t->h = h;
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
}

CamerinoTarget *camerino_gl_target_new(CamerinoGL *gl, int w, int h)
{
    if (w < 1) w = 1;
    if (h < 1) h = 1;
    CamerinoTarget *t = calloc(1, sizeof(*t));
    if (!t)
        return NULL;
    create_target_storage(gl, t, w, h);
    return t;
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
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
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

static void draw_quad(CamerinoGL *gl, CamerinoTarget *target,
                      uint32_t texture, float tex_w, float tex_h,
                      float x, float y, float w, float h,
                      float crop_l, float crop_t, float crop_r, float crop_b,
                      float opacity, float swizzle, float premult, float opaque, int flip,
                      int copy, float scale)
{
    if (!target || target->w <= 0 || target->h <= 0)
        return;
    if (tex_w <= 0.0f || tex_h <= 0.0f)
        return;
    float tw = (float)target->w;
    float th = (float)target->h;
    float dx0 = x * scale;
    float dy0 = y * scale;
    float dx1 = (x + w) * scale;
    float dy1 = (y + h) * scale;
    float nx0 = dx0 / tw * 2.0f - 1.0f;
    float nx1 = dx1 / tw * 2.0f - 1.0f;
    float ny0 = 1.0f - dy0 / th * 2.0f;
    float ny1 = 1.0f - dy1 / th * 2.0f;

    float sx0 = crop_l;
    float sy0 = crop_t;
    float sx1 = tex_w - crop_r;
    float sy1 = tex_h - crop_b;
    if (sx1 <= sx0) sx1 = sx0 + 1.0f;
    if (sy1 <= sy0) sy1 = sy0 + 1.0f;
    float u0 = sx0 / tex_w;
    float u1 = sx1 / tex_w;
    float v_top = flip ? 1.0f - (sy0 / tex_h) : (sy0 / tex_h);
    float v_bot = flip ? 1.0f - (sy1 / tex_h) : (sy1 / tex_h);

    float verts[16] = {
        nx0, ny0, u0, v_top,
        nx1, ny0, u1, v_top,
        nx0, ny1, u0, v_bot,
        nx1, ny1, u1, v_bot,
    };

    glUseProgram(gl->prog);
    glBindBuffer(GL_ARRAY_BUFFER, gl->vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof(verts), verts, GL_STREAM_DRAW);
    glEnableVertexAttribArray((GLuint)gl->a_pos);
    glEnableVertexAttribArray((GLuint)gl->a_uv);
    glVertexAttribPointer((GLuint)gl->a_pos, 2, GL_FLOAT, GL_FALSE, 4 * sizeof(float), (void *)0);
    glVertexAttribPointer((GLuint)gl->a_uv, 2, GL_FLOAT, GL_FALSE, 4 * sizeof(float), (void *)(2 * sizeof(float)));

    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glUniform1i(gl->u_tex, 0);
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
    glDisable(GL_BLEND);
}

void camerino_gl_draw_texture(CamerinoGL *gl, CamerinoTarget *target,
                              uint32_t texture, float tex_w, float tex_h,
                              float x, float y, float w, float h,
                              float crop_l, float crop_t, float crop_r, float crop_b,
                              float opacity, int flags, float scale)
{
    (void)gl;
    draw_quad(gl, target, texture, tex_w, tex_h, x, y, w, h, crop_l, crop_t, crop_r, crop_b,
              opacity,
              (flags & CAM_FLAG_SWIZZLE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_PREMULT) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_OPAQUE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_FLIP) ? 1 : 0,
              (flags & CAM_FLAG_COPY) ? 1 : 0,
              scale);
}

void camerino_gl_draw_target(CamerinoGL *gl, CamerinoTarget *target, CamerinoTarget *source,
                             float x, float y, float w, float h, float opacity, float scale)
{
    if (!source)
        return;
    draw_quad(gl, target, source->tex, (float)source->w, (float)source->h,
              x, y, w, h, 0.0f, 0.0f, 0.0f, 0.0f, opacity,
              0.0f, 0.0f, 1.0f, 1, 0, scale);
}

void camerino_gl_draw_target_ex(CamerinoGL *gl, CamerinoTarget *target, CamerinoTarget *source,
                                float x, float y, float w, float h,
                                float crop_l, float crop_t, float crop_r, float crop_b,
                                float opacity, int flags, float scale)
{
    if (!source)
        return;
    draw_quad(gl, target, source->tex, (float)source->w, (float)source->h,
              x, y, w, h, crop_l, crop_t, crop_r, crop_b, opacity,
              (flags & CAM_FLAG_SWIZZLE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_PREMULT) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_OPAQUE) ? 1.0f : 0.0f,
              (flags & CAM_FLAG_FLIP) ? 1 : 0,
              (flags & CAM_FLAG_COPY) ? 1 : 0,
              scale);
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
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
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
    // Make sure all pending draws into the target have completed before
    // sharing its backing buffer with another GPU context.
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
