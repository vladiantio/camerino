#define _GNU_SOURCE
#include "wpe_platform.h"

#include <EGL/egl.h>
#include <wpe/webkit.h>
#include <wpe/wpe-platform.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    WPEDisplay parent;
} MyDisplay;
typedef struct {
    WPEDisplayClass parent_class;
} MyDisplayClass;
G_DEFINE_TYPE(MyDisplay, my_display, WPE_TYPE_DISPLAY)

typedef struct {
    WPEToplevel parent;
} MyToplevel;
typedef struct {
    WPEToplevelClass parent_class;
} MyToplevelClass;
G_DEFINE_TYPE(MyToplevel, my_toplevel, WPE_TYPE_TOPLEVEL)

typedef struct {
    WPEView parent;
    CamerinoWebFrameCb cb;
    void *user;
} MyView;
typedef struct {
    WPEViewClass parent_class;
} MyViewClass;
G_DEFINE_TYPE(MyView, my_view, WPE_TYPE_VIEW)

static EGLDisplay g_egl = EGL_NO_DISPLAY;
static WPEDRMDevice *g_drm = NULL;
static WPEDisplay *g_display = NULL;
static CamerinoGlPrepareCb g_prepare_cb = NULL;
static void *g_prepare_user = NULL;

struct CamerinoWeb {
    WebKitWebView *view;
    MyView *wpe_view;
};

static const char *UNLOCK_JS =
    "(function(){\n"
    "  try {\n"
    "    var AC = window.AudioContext || window.webkitAudioContext;\n"
    "    if (AC) {\n"
    "      window.__camerinoContexts = [];\n"
    "      var Wrapped = function() {\n"
    "        var ctx = new (Function.prototype.bind.apply(AC, [null].concat(Array.prototype.slice.call(arguments))))();\n"
    "        window.__camerinoContexts.push(ctx);\n"
    "        return ctx;\n"
    "      };\n"
    "      Wrapped.prototype = AC.prototype;\n"
    "      try { window.AudioContext = Wrapped; window.webkitAudioContext = Wrapped; } catch (e) {}\n"
    "    }\n"
    "    var unlock = function() {\n"
    "      try { document.querySelectorAll('audio,video').forEach(function(el){ if (el.paused && el.autoplay) el.play().catch(function(){}); }); } catch (e) {}\n"
    "      try { (window.__camerinoContexts || []).forEach(function(c){ if (c.state !== 'running') c.resume().catch(function(){}); }); } catch (e) {}\n"
    "    };\n"
    "    ['pointerdown','mousedown','click','keydown','touchstart'].forEach(function(ev){\n"
    "      window.addEventListener(ev, unlock, true);\n"
    "    });\n"
    "  } catch (e) {}\n"
    "})();\n";

/* ---------------- MyView ---------------- */

static gboolean my_view_can_be_mapped(WPEView *view)
{
    (void)view;
    return TRUE;
}

static gboolean my_view_render_buffer(WPEView *view, WPEBuffer *buffer,
                                      const WPERectangle *damage_rects, guint n_damage_rects,
                                      GError **error)
{
    (void)damage_rects;
    (void)n_damage_rects;
    (void)error;
    if (g_prepare_cb)
        g_prepare_cb(g_prepare_user);
    MyView *self = (MyView *)view;
    int w = wpe_buffer_get_width(buffer);
    int h = wpe_buffer_get_height(buffer);
    void *egl_image = wpe_buffer_import_to_egl_image(buffer, NULL);
    if (egl_image) {
        if (self->cb)
            self->cb(self->user, NULL, w, h, egl_image, NULL, 0);
    } else {
        GError *err = NULL;
        GBytes *bytes = wpe_buffer_import_to_pixels(buffer, &err);
        if (bytes) {
            gsize size = 0;
            const uint8_t *pixels = g_bytes_get_data(bytes, &size);
            int stride = w * 4;
            if (pixels && self->cb)
                self->cb(self->user, NULL, w, h, NULL, pixels, stride);
            g_bytes_unref(bytes);
        } else if (err) {
            g_error_free(err);
        }
    }
    wpe_view_buffer_rendered(view, buffer);
    wpe_view_buffer_released(view, buffer);
    return TRUE;
}

static void my_view_class_init(MyViewClass *klass)
{
    WPEViewClass *vc = WPE_VIEW_CLASS(klass);
    vc->can_be_mapped = my_view_can_be_mapped;
    vc->render_buffer = my_view_render_buffer;
}

static void on_toplevel_changed(MyView *self, GParamSpec *pspec, gpointer data)
{
    (void)pspec;
    (void)data;
    WPEToplevel *tl = wpe_view_get_toplevel(WPE_VIEW(self));
    if (!tl)
        return;
    int w = 0, h = 0;
    wpe_toplevel_get_size(tl, &w, &h);
    if (w <= 0 || h <= 0) {
        w = 1280;
        h = 720;
    }
    wpe_view_resized(WPE_VIEW(self), w, h);
    wpe_view_set_visible(WPE_VIEW(self), TRUE);
    wpe_view_map(WPE_VIEW(self));
    wpe_view_focus_in(WPE_VIEW(self));
}

static void my_view_init(MyView *self)
{
    self->cb = NULL;
    self->user = NULL;
    g_signal_connect(self, "notify::toplevel", G_CALLBACK(on_toplevel_changed), NULL);
}

/* ---------------- MyToplevel ---------------- */

static void my_toplevel_constructed(GObject *object)
{
    G_OBJECT_CLASS(my_toplevel_parent_class)->constructed(object);
    WPEToplevel *tl = WPE_TOPLEVEL(object);
    wpe_toplevel_resized(tl, 1280, 720);
    wpe_toplevel_state_changed(tl, WPE_TOPLEVEL_STATE_ACTIVE);
}

static gboolean my_toplevel_resize_views(WPEToplevel *tl, WPEView *view, gpointer data)
{
    (void)tl;
    const int *dims = data;
    wpe_view_resized(view, dims[0], dims[1]);
    return FALSE;
}

static gboolean my_toplevel_resize(WPEToplevel *tl, int width, int height)
{
    wpe_toplevel_resized(tl, width, height);
    int dims[2] = { width, height };
    wpe_toplevel_foreach_view(tl, my_toplevel_resize_views, dims);
    return TRUE;
}

static void my_toplevel_class_init(MyToplevelClass *klass)
{
    G_OBJECT_CLASS(klass)->constructed = my_toplevel_constructed;
    WPE_TOPLEVEL_CLASS(klass)->resize = my_toplevel_resize;
}

static void my_toplevel_init(MyToplevel *self)
{
    (void)self;
}

/* ---------------- MyDisplay ---------------- */

static gboolean my_display_connect(WPEDisplay *display, GError **error)
{
    (void)display;
    if (g_egl == EGL_NO_DISPLAY || !g_drm) {
        g_set_error(error, WPE_DISPLAY_ERROR, WPE_DISPLAY_ERROR_CONNECTION_FAILED,
                    "Camerino GL/DRM hooks not initialized");
        return FALSE;
    }
    return TRUE;
}

static gpointer my_display_get_egl_display(WPEDisplay *display, GError **error)
{
    (void)display;
    (void)error;
    return g_egl;
}

static WPEDRMDevice *my_display_get_drm_device(WPEDisplay *display)
{
    (void)display;
    return g_drm;
}

static WPEToplevel *my_display_create_toplevel(WPEDisplay *display, guint max_views)
{
    return WPE_TOPLEVEL(g_object_new(my_toplevel_get_type(), "display", display, "max-views", max_views, NULL));
}

static WPEView *my_display_create_view(WPEDisplay *display)
{
    return WPE_VIEW(g_object_new(my_view_get_type(), "display", display, NULL));
}

static void my_display_class_init(MyDisplayClass *klass)
{
    WPEDisplayClass *dc = WPE_DISPLAY_CLASS(klass);
    dc->connect = my_display_connect;
    dc->get_egl_display = my_display_get_egl_display;
    dc->get_drm_device = my_display_get_drm_device;
    dc->create_toplevel = my_display_create_toplevel;
    dc->create_view = my_display_create_view;
}

static void my_display_init(MyDisplay *self)
{
    (void)self;
}

/* ---------------- Public API ---------------- */

int camerino_web_init(void *egl_display, const char *drm_card, const char *drm_render,
                      CamerinoGlPrepareCb prepare_cb, void *prepare_user)
{
    g_egl = (EGLDisplay)egl_display;
    g_prepare_cb = prepare_cb;
    g_prepare_user = prepare_user;
    if (!g_egl || !drm_card || !drm_render)
        return 0;
    if (!g_drm)
        g_drm = wpe_drm_device_new(drm_card, drm_render);
    if (!g_drm)
        return 0;
    if (!g_display) {
        g_display = WPE_DISPLAY(g_object_new(my_display_get_type(), NULL));
        GError *err = NULL;
        if (!wpe_display_connect(g_display, &err)) {
            fprintf(stderr, "camerino: WPE display connect failed: %s\n", err ? err->message : "unknown");
            if (err)
                g_error_free(err);
            g_object_unref(g_display);
            g_display = NULL;
            return 0;
        }
        wpe_display_set_available_input_devices(g_display, WPE_AVAILABLE_INPUT_DEVICE_NONE);
    }
    return 1;
}

static void on_load_changed(WebKitWebView *view, WebKitLoadEvent event, gpointer data)
{
    (void)view;
    CamerinoWeb *web = data;
    if (event == WEBKIT_LOAD_FINISHED && web && web->wpe_view) {
        WPEView *wv = WPE_VIEW(web->wpe_view);
        double x = (double)wpe_view_get_width(wv) - 2.0;
        double y = (double)wpe_view_get_height(wv) - 2.0;
        if (x < 1.0) x = 1.0;
        if (y < 1.0) y = 1.0;
        guint32 t = (guint32)(g_get_monotonic_time() / 1000);
        WPEEvent *ev = wpe_event_pointer_move_new(WPE_EVENT_POINTER_MOVE, wv,
                                                  WPE_INPUT_SOURCE_MOUSE, t, 0, x, y, 0.0, 0.0);
        if (ev) { wpe_view_event(wv, ev); wpe_event_unref(ev); }
        ev = wpe_event_pointer_button_new(WPE_EVENT_POINTER_DOWN, wv,
                                          WPE_INPUT_SOURCE_MOUSE, t, 0, WPE_BUTTON_PRIMARY, x, y, 1);
        if (ev) { wpe_view_event(wv, ev); wpe_event_unref(ev); }
        ev = wpe_event_pointer_button_new(WPE_EVENT_POINTER_UP, wv,
                                          WPE_INPUT_SOURCE_MOUSE, t + 10, 0, WPE_BUTTON_PRIMARY, x, y, 0);
        if (ev) { wpe_view_event(wv, ev); wpe_event_unref(ev); }
    }
}

static gboolean on_load_failed(WebKitWebView *view, WebKitLoadEvent event, const char *uri, GError *error, gpointer data)
{
    (void)view; (void)event; (void)data;
    fprintf(stderr, "camerino[wpe]: load failed uri=%s: %s\n", uri ? uri : "?", error ? error->message : "?");
    return FALSE;
}

CamerinoWeb *camerino_web_new(const char *url, int width, int height, int transparent,
                              const char *css, const char *js, int muted,
                              CamerinoWebFrameCb cb, void *user)
{
    if (!g_display)
        return NULL;
    if (width <= 0)
        width = 1280;
    if (height <= 0)
        height = 720;

    WebKitUserContentManager *ucm = webkit_user_content_manager_new();
    {
        WebKitUserScript *unlock = webkit_user_script_new(
            UNLOCK_JS, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
            WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, NULL, NULL);
        webkit_user_content_manager_add_script(ucm, unlock);
        webkit_user_script_unref(unlock);
    }
    if (css && *css) {
        WebKitUserStyleSheet *sheet = webkit_user_style_sheet_new(
            css, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES, WEBKIT_USER_STYLE_LEVEL_USER, NULL, NULL);
        webkit_user_content_manager_add_style_sheet(ucm, sheet);
        webkit_user_style_sheet_unref(sheet);
    }
    if (js && *js) {
        WebKitUserScript *script = webkit_user_script_new(
            js, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END, NULL, NULL);
        webkit_user_content_manager_add_script(ucm, script);
        webkit_user_script_unref(script);
    }

    WebKitSettings *settings = webkit_settings_new_with_settings(
        "enable-javascript", TRUE,
        "enable-webaudio", TRUE,
        "enable-media", TRUE,
        "media-playback-requires-user-gesture", FALSE,
        "enable-media-stream", TRUE,
        "enable-mediasource", TRUE,
        NULL);
    WebKitWebView *view = WEBKIT_WEB_VIEW(g_object_new(WEBKIT_TYPE_WEB_VIEW,
                                                       "display", g_display,
                                                       "user-content-manager", ucm,
                                                       "settings", settings,
                                                       NULL));
    g_object_unref(ucm);
    if (!view) {
        g_object_unref(settings);
        return NULL;
    }
    g_object_unref(settings);

    WebKitColor bg;
    if (transparent) {
        bg.red = 0.0; bg.green = 0.0; bg.blue = 0.0; bg.alpha = 0.0;
    } else {
        bg.red = 1.0; bg.green = 1.0; bg.blue = 1.0; bg.alpha = 1.0;
    }
    webkit_web_view_set_background_color(view, &bg);
    webkit_web_view_set_is_muted(view, muted ? TRUE : FALSE);

    WPEView *wv = webkit_web_view_get_wpe_view(view);
    if (!wv) {
        g_object_unref(view);
        return NULL;
    }
    MyView *mv = (MyView *)wv;
    mv->cb = cb;
    mv->user = user;
    WPEToplevel *tl = wpe_view_get_toplevel(wv);
    if (tl)
        wpe_toplevel_resized(tl, width, height);
    wpe_view_resized(wv, width, height);
    wpe_view_set_visible(wv, TRUE);
    wpe_view_map(wv);
    wpe_view_focus_in(wv);

    CamerinoWeb *web = calloc(1, sizeof(*web));
    if (!web) {
        g_object_unref(view);
        return NULL;
    }
    web->view = view;
    web->wpe_view = mv;
    g_signal_connect(view, "load-changed", G_CALLBACK(on_load_changed), web);
    g_signal_connect(view, "load-failed", G_CALLBACK(on_load_failed), NULL);
    if (url && *url)
        webkit_web_view_load_uri(view, url);
    else
        webkit_web_view_load_uri(view, "about:blank");
    return web;
}


void camerino_web_set_muted(CamerinoWeb *web, int muted)
{
    if (web && web->view)
        webkit_web_view_set_is_muted(web->view, muted ? TRUE : FALSE);
}

void camerino_web_reload(CamerinoWeb *web)
{
    if (web && web->view)
        webkit_web_view_reload(web->view);
}

void camerino_web_destroy(CamerinoWeb *web)
{
    if (!web)
        return;
    if (web->view)
        g_object_unref(web->view);
    free(web);
}
