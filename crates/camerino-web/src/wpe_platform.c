#define _GNU_SOURCE
#include "wpe_platform.h"

#include <EGL/egl.h>
#include <glib/gstdio.h>
#include <wpe/webkit.h>
#include <wpe/wpe-platform.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---------------- Clipboard ---------------- */

typedef struct {
    WPEClipboard parent;
} MyClipboard;
typedef struct {
    WPEClipboardClass parent_class;
} MyClipboardClass;
G_DEFINE_TYPE(MyClipboard, my_clipboard, WPE_TYPE_CLIPBOARD)

static char *g_clipboard_text = NULL;
static char *g_clipboard_write = NULL;
static WPEClipboard *g_clipboard_obj = NULL;

static void my_clipboard_changed(WPEClipboard *clipboard, GPtrArray *formats,
                                 gboolean is_local, WPEClipboardContent *content)
{
    WPEClipboardClass *parent = WPE_CLIPBOARD_CLASS(my_clipboard_parent_class);
    if (parent && parent->changed)
        parent->changed(clipboard, formats, is_local, content);
    char *text = content ? g_strdup(wpe_clipboard_content_get_text(content)) : NULL;
    if (content && !text) {
        static const char *text_formats[] = {
            "text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "text/html"
        };
        for (size_t i = 0; !text && i < G_N_ELEMENTS(text_formats); i++) {
            GBytes *bytes = wpe_clipboard_content_get_bytes(content, text_formats[i]);
            if (!bytes)
                continue;
            gsize size = 0;
            const char *data = g_bytes_get_data(bytes, &size);
            if (data && size > 0) {
                text = g_strndup(data, size);
            }
            g_bytes_unref(bytes);
        }
    }
    if (text) {
        g_free(g_clipboard_text);
        g_clipboard_text = text;
        g_free(g_clipboard_write);
        g_clipboard_write = g_strdup(text);
    }
}

static GBytes *my_clipboard_read(WPEClipboard *clipboard, const char *format)
{
    if (format && (g_str_has_prefix(format, "text/plain") ||
                   g_str_equal(format, "UTF8_STRING") ||
                   g_str_equal(format, "text"))) {
        if (!g_clipboard_text)
            return NULL;
        return g_bytes_new(g_clipboard_text, strlen(g_clipboard_text));
    }
    WPEClipboardClass *parent = WPE_CLIPBOARD_CLASS(my_clipboard_parent_class);
    if (parent && parent->read)
        return parent->read(clipboard, format);
    return NULL;
}

static void my_clipboard_class_init(MyClipboardClass *klass)
{
    WPEClipboardClass *cc = WPE_CLIPBOARD_CLASS(klass);
    cc->changed = my_clipboard_changed;
    cc->read = my_clipboard_read;
}

static void my_clipboard_init(MyClipboard *self)
{
    (void)self;
}

/* ---------------- MyDisplay / MyToplevel / MyView ---------------- */

typedef struct {
    WPEDisplay parent;
    WPEClipboard *clipboard;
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

struct CamerinoWeb;

typedef struct {
    WPEView parent;
    CamerinoWebFrameCb cb;
    CamerinoWebCursorCb cursor_cb;
    void *user;
} MyView;
typedef struct {
    WPEViewClass parent_class;
} MyViewClass;
G_DEFINE_TYPE(MyView, my_view, WPE_TYPE_VIEW)

static EGLDisplay g_egl = EGL_NO_DISPLAY;
static WPEDRMDevice *g_drm = NULL;
static WPEDisplay *g_display = NULL;
static WebKitNetworkSession *g_session = NULL;
static CamerinoGlPrepareCb g_prepare_cb = NULL;
static void *g_prepare_user = NULL;
static gboolean g_clear_pending = FALSE;
static gboolean g_clear_done = FALSE;

typedef enum {
    PENDING_SCRIPT_DIALOG,
    PENDING_AUTH,
    PENDING_FILE_CHOOSER,
} PendingKind;

typedef struct {
    PendingKind kind;
    gpointer obj;
} PendingEntry;

struct CamerinoWeb {
    WebKitWebView *view;
    MyView *wpe_view;
    CamerinoWebCallbacks callbacks;
    GHashTable *pending;
    int next_id;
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

static void my_view_set_cursor_from_name(WPEView *view, const char *name)
{
    MyView *self = (MyView *)view;
    if (self->cursor_cb)
        self->cursor_cb(self->user, name ? name : "default", NULL, 0, 0, 0, 0, 0);
}

static void my_view_set_cursor_from_bytes(WPEView *view, GBytes *bytes, guint width,
                                          guint height, guint stride, guint hotspot_x,
                                          guint hotspot_y)
{
    MyView *self = (MyView *)view;
    if (!self->cursor_cb)
        return;
    gsize size = 0;
    const uint8_t *pixels = bytes ? g_bytes_get_data(bytes, &size) : NULL;
    self->cursor_cb(self->user, NULL, pixels, (int)width, (int)height, (int)stride,
                    (int)hotspot_x, (int)hotspot_y);
}

static void my_view_class_init(MyViewClass *klass)
{
    WPEViewClass *vc = WPE_VIEW_CLASS(klass);
    vc->can_be_mapped = my_view_can_be_mapped;
    vc->render_buffer = my_view_render_buffer;
    vc->set_cursor_from_name = my_view_set_cursor_from_name;
    vc->set_cursor_from_bytes = my_view_set_cursor_from_bytes;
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
    self->cursor_cb = NULL;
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

static WPEClipboard *my_display_get_clipboard(WPEDisplay *display)
{
    MyDisplay *self = (MyDisplay *)display;
    if (!self->clipboard) {
        self->clipboard = WPE_CLIPBOARD(g_object_new(my_clipboard_get_type(),
                                                     "display", display, NULL));
        g_clipboard_obj = self->clipboard;
    }
    return self->clipboard;
}

static void my_display_class_init(MyDisplayClass *klass)
{
    WPEDisplayClass *dc = WPE_DISPLAY_CLASS(klass);
    dc->connect = my_display_connect;
    dc->get_egl_display = my_display_get_egl_display;
    dc->get_drm_device = my_display_get_drm_device;
    dc->create_toplevel = my_display_create_toplevel;
    dc->create_view = my_display_create_view;
    dc->get_clipboard = my_display_get_clipboard;
}

static void my_display_init(MyDisplay *self)
{
    self->clipboard = NULL;
}

/* ---------------- Pending dialog requests ---------------- */

static void pending_entry_free(gpointer data)
{
    PendingEntry *entry = data;
    if (!entry)
        return;
    switch (entry->kind) {
    case PENDING_SCRIPT_DIALOG:
        if (entry->obj)
            webkit_script_dialog_unref(entry->obj);
        break;
    case PENDING_AUTH:
        if (entry->obj) {
            webkit_authentication_request_cancel(entry->obj);
            g_object_unref(entry->obj);
        }
        break;
    case PENDING_FILE_CHOOSER:
        if (entry->obj) {
            webkit_file_chooser_request_cancel(entry->obj);
            g_object_unref(entry->obj);
        }
        break;
    }
    g_free(entry);
}

static int reserve_pending(CamerinoWeb *web, PendingKind kind, gpointer obj)
{
    if (!web || !web->pending)
        return 0;
    int id = web->next_id++;
    if (web->next_id <= 0)
        web->next_id = 1;
    PendingEntry *entry = g_new0(PendingEntry, 1);
    entry->kind = kind;
    entry->obj = obj;
    g_hash_table_insert(web->pending, GINT_TO_POINTER(id), entry);
    return id;
}

static PendingEntry *take_pending(CamerinoWeb *web, int id, PendingKind kind)
{
    if (!web || !web->pending)
        return NULL;
    PendingEntry *entry = g_hash_table_lookup(web->pending, GINT_TO_POINTER(id));
    if (!entry || entry->kind != kind)
        return NULL;
    g_hash_table_steal(web->pending, GINT_TO_POINTER(id));
    return entry;
}

/* ---------------- WebKit signals ---------------- */

static gboolean on_script_dialog(WebKitWebView *view, WebKitScriptDialog *dialog, gpointer data)
{
    (void)view;
    CamerinoWeb *web = data;
    if (!web || !web->callbacks.script_dialog)
        return FALSE;
    WebKitScriptDialogType type = webkit_script_dialog_get_dialog_type(dialog);
    const char *default_text = NULL;
    if (type == WEBKIT_SCRIPT_DIALOG_PROMPT)
        default_text = webkit_script_dialog_prompt_get_default_text(dialog);
    webkit_script_dialog_ref(dialog);
    int id = reserve_pending(web, PENDING_SCRIPT_DIALOG, dialog);
    if (id == 0) {
        webkit_script_dialog_unref(dialog);
        return FALSE;
    }
    web->callbacks.script_dialog(web->callbacks.user, id, (int)type,
                                 webkit_script_dialog_get_message(dialog), default_text);
    return TRUE;
}

static gboolean on_authenticate(WebKitWebView *view, WebKitAuthenticationRequest *request,
                                gpointer data)
{
    (void)view;
    CamerinoWeb *web = data;
    if (!web || !web->callbacks.auth)
        return FALSE;
    g_object_ref(request);
    int id = reserve_pending(web, PENDING_AUTH, request);
    if (id == 0) {
        g_object_unref(request);
        return FALSE;
    }
    const char *host = webkit_authentication_request_get_host(request);
    const char *realm = webkit_authentication_request_get_realm(request);
    web->callbacks.auth(web->callbacks.user, id, host ? host : "",
                        (int)webkit_authentication_request_get_port(request),
                        realm ? realm : "",
                        webkit_authentication_request_is_for_proxy(request) ? 1 : 0,
                        webkit_authentication_request_is_retry(request) ? 1 : 0);
    return TRUE;
}

static gboolean on_run_file_chooser(WebKitWebView *view, WebKitFileChooserRequest *request,
                                    gpointer data)
{
    (void)view;
    CamerinoWeb *web = data;
    if (!web || !web->callbacks.file_chooser)
        return FALSE;
    g_object_ref(request);
    int id = reserve_pending(web, PENDING_FILE_CHOOSER, request);
    if (id == 0) {
        g_object_unref(request);
        return FALSE;
    }
    web->callbacks.file_chooser(web->callbacks.user, id,
                                webkit_file_chooser_request_get_select_multiple(request) ? 1 : 0);
    return TRUE;
}

static gboolean on_context_menu(WebKitWebView *view, WebKitContextMenu *menu,
                                WebKitHitTestResult *hit_test_result, gpointer data)
{
    (void)view;
    (void)menu;
    (void)hit_test_result;
    (void)data;
    return TRUE;
}

static gboolean on_decide_policy(WebKitWebView *view, WebKitPolicyDecision *decision,
                                 WebKitPolicyDecisionType type, gpointer data)
{
    (void)data;
    if (type == WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION) {
        WebKitNavigationPolicyDecision *nav = WEBKIT_NAVIGATION_POLICY_DECISION(decision);
        WebKitNavigationAction *action =
            webkit_navigation_policy_decision_get_navigation_action(nav);
        if (action) {
            WebKitURIRequest *request = webkit_navigation_action_get_request(action);
            const char *uri = request ? webkit_uri_request_get_uri(request) : NULL;
            if (uri && *uri && !g_str_has_prefix(uri, "javascript:"))
                webkit_web_view_load_uri(view, uri);
        }
        webkit_policy_decision_ignore(decision);
        return TRUE;
    }
    if (type == WEBKIT_POLICY_DECISION_TYPE_RESPONSE) {
        WebKitResponsePolicyDecision *response = WEBKIT_RESPONSE_POLICY_DECISION(decision);
        if (webkit_response_policy_decision_is_main_frame_main_resource(response) &&
            !webkit_response_policy_decision_is_mime_type_supported(response)) {
            webkit_policy_decision_ignore(decision);
            return TRUE;
        }
    }
    return FALSE;
}

static void on_download_started(WebKitNetworkSession *session, WebKitDownload *download,
                                gpointer data)
{
    (void)session;
    (void)data;
    webkit_download_cancel(download);
}

static void on_data_cleared(GObject *source, GAsyncResult *result, gpointer data)
{
    (void)data;
    GError *err = NULL;
    webkit_website_data_manager_clear_finish(WEBKIT_WEBSITE_DATA_MANAGER(source), result, &err);
    if (err) {
        fprintf(stderr, "camerino[wpe]: clear browser data failed: %s\n", err->message);
        g_error_free(err);
    }
    g_clear_pending = FALSE;
    g_clear_done = TRUE;
}

static void on_load_changed(WebKitWebView *view, WebKitLoadEvent event, gpointer data)
{
    (void)view;
    CamerinoWeb *web = data;
    if (web && web->callbacks.load_state) {
        if (event == WEBKIT_LOAD_STARTED)
            web->callbacks.load_state(web->callbacks.user, 0);
        else if (event == WEBKIT_LOAD_FINISHED)
            web->callbacks.load_state(web->callbacks.user, 1);
    }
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
    (void)view; (void)event;
    CamerinoWeb *web = data;
    if (web && web->callbacks.load_state)
        web->callbacks.load_state(web->callbacks.user, 2);
    fprintf(stderr, "camerino[wpe]: load failed uri=%s: %s\n", uri ? uri : "?", error ? error->message : "?");
    return FALSE;
}

/* ---------------- Public API ---------------- */

int camerino_web_init(void *egl_display, const char *drm_card, const char *drm_render,
                      CamerinoGlPrepareCb prepare_cb, void *prepare_user,
                      const char *data_dir, const char *cache_dir)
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
    if (!g_session && data_dir && *data_dir) {
        if (cache_dir && *cache_dir)
            g_mkdir_with_parents(cache_dir, 0700);
        g_mkdir_with_parents(data_dir, 0700);
        g_session = webkit_network_session_new(data_dir,
                                               (cache_dir && *cache_dir) ? cache_dir : data_dir);
        if (g_session)
            g_signal_connect(g_session, "download-started", G_CALLBACK(on_download_started), NULL);
    }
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
        wpe_display_set_available_input_devices(g_display,
                                                WPE_AVAILABLE_INPUT_DEVICE_MOUSE |
                                                WPE_AVAILABLE_INPUT_DEVICE_KEYBOARD);
    }
    return 1;
}

CamerinoWeb *camerino_web_new(const char *url, int width, int height, int transparent,
                              const char *css, const char *js, int muted,
                              const CamerinoWebCallbacks *callbacks)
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
    WebKitWebView *view = NULL;
    if (g_session) {
        view = WEBKIT_WEB_VIEW(g_object_new(WEBKIT_TYPE_WEB_VIEW,
                                            "display", g_display,
                                            "network-session", g_session,
                                            "user-content-manager", ucm,
                                            "settings", settings,
                                            NULL));
    } else {
        view = WEBKIT_WEB_VIEW(g_object_new(WEBKIT_TYPE_WEB_VIEW,
                                            "display", g_display,
                                            "user-content-manager", ucm,
                                            "settings", settings,
                                            NULL));
    }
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
    if (callbacks)
        web->callbacks = *callbacks;
    web->pending = g_hash_table_new_full(g_direct_hash, g_direct_equal, NULL, pending_entry_free);
    web->next_id = 1;

    mv->cb = web->callbacks.frame;
    mv->cursor_cb = web->callbacks.cursor;
    mv->user = web->callbacks.user;

    g_signal_connect(view, "load-changed", G_CALLBACK(on_load_changed), web);
    g_signal_connect(view, "load-failed", G_CALLBACK(on_load_failed), web);
    g_signal_connect(view, "script-dialog", G_CALLBACK(on_script_dialog), web);
    g_signal_connect(view, "authenticate", G_CALLBACK(on_authenticate), web);
    g_signal_connect(view, "run-file-chooser", G_CALLBACK(on_run_file_chooser), web);
    g_signal_connect(view, "context-menu", G_CALLBACK(on_context_menu), web);
    g_signal_connect(view, "decide-policy", G_CALLBACK(on_decide_policy), web);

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

void camerino_web_set_visible(CamerinoWeb *web, int visible)
{
    if (!web || !web->wpe_view)
        return;
    WPEView *view = WPE_VIEW(web->wpe_view);
    if (visible) {
        wpe_view_set_visible(view, TRUE);
        wpe_view_map(view);
    } else {
        wpe_view_set_visible(view, FALSE);
        wpe_view_unmap(view);
    }
}

void camerino_web_reload(CamerinoWeb *web)
{
    if (web && web->view)
        webkit_web_view_reload(web->view);
}

void camerino_web_load_uri(CamerinoWeb *web, const char *uri)
{
    if (web && web->view && uri)
        webkit_web_view_load_uri(web->view, uri);
}

void camerino_web_load_html(CamerinoWeb *web, const char *content, const char *base_uri)
{
    if (web && web->view && content)
        webkit_web_view_load_html(web->view, content, base_uri);
}

void camerino_web_go_back(CamerinoWeb *web)
{
    if (web && web->view && webkit_web_view_can_go_back(web->view))
        webkit_web_view_go_back(web->view);
}

void camerino_web_go_forward(CamerinoWeb *web)
{
    if (web && web->view && webkit_web_view_can_go_forward(web->view))
        webkit_web_view_go_forward(web->view);
}

void camerino_web_set_focus(CamerinoWeb *web, int focused)
{
    if (!web || !web->wpe_view)
        return;
    WPEView *wv = WPE_VIEW(web->wpe_view);
    if (focused)
        wpe_view_focus_in(wv);
    else
        wpe_view_focus_out(wv);
}

static guint32 event_time_ms(void)
{
    return (guint32)(g_get_monotonic_time() / 1000);
}

void camerino_web_pointer_move(CamerinoWeb *web, int kind, double x, double y,
                               double delta_x, double delta_y, unsigned int modifiers)
{
    if (!web || !web->wpe_view)
        return;
    WPEView *wv = WPE_VIEW(web->wpe_view);
    WPEEventType type = WPE_EVENT_POINTER_MOVE;
    if (kind == 1)
        type = WPE_EVENT_POINTER_ENTER;
    else if (kind == 2)
        type = WPE_EVENT_POINTER_LEAVE;
    WPEEvent *ev = wpe_event_pointer_move_new(type, wv, WPE_INPUT_SOURCE_MOUSE,
                                              event_time_ms(), (WPEModifiers)modifiers,
                                              x, y, delta_x, delta_y);
    if (ev) {
        wpe_view_event(wv, ev);
        wpe_event_unref(ev);
    }
}

void camerino_web_pointer_button(CamerinoWeb *web, int pressed, unsigned int button,
                                 double x, double y, unsigned int modifiers,
                                 unsigned int press_count)
{
    if (!web || !web->wpe_view)
        return;
    WPEView *wv = WPE_VIEW(web->wpe_view);
    // WPE rejects a non-zero press count on release events.
    guint count = pressed ? (press_count ? press_count : 1) : 0;
    WPEEvent *ev = wpe_event_pointer_button_new(
        pressed ? WPE_EVENT_POINTER_DOWN : WPE_EVENT_POINTER_UP, wv,
        WPE_INPUT_SOURCE_MOUSE, event_time_ms(), (WPEModifiers)modifiers,
        button, x, y, count);
    if (ev) {
        wpe_view_event(wv, ev);
        wpe_event_unref(ev);
    }
}

void camerino_web_scroll(CamerinoWeb *web, double x, double y, double delta_x,
                         double delta_y, int precise, unsigned int modifiers)
{
    if (!web || !web->wpe_view)
        return;
    WPEView *wv = WPE_VIEW(web->wpe_view);
    WPEEvent *ev = wpe_event_scroll_new(wv, WPE_INPUT_SOURCE_MOUSE, event_time_ms(),
                                        (WPEModifiers)modifiers, delta_x, delta_y,
                                        precise ? TRUE : FALSE, FALSE, x, y);
    if (ev) {
        wpe_view_event(wv, ev);
        wpe_event_unref(ev);
    }
}

void camerino_web_key(CamerinoWeb *web, int pressed, unsigned int keycode,
                      unsigned int keyval, unsigned int modifiers)
{
    if (!web || !web->wpe_view)
        return;
    WPEView *wv = WPE_VIEW(web->wpe_view);
    WPEEvent *ev = wpe_event_keyboard_new(
        pressed ? WPE_EVENT_KEYBOARD_KEY_DOWN : WPE_EVENT_KEYBOARD_KEY_UP, wv,
        WPE_INPUT_SOURCE_KEYBOARD, event_time_ms(), (WPEModifiers)modifiers,
        keycode, keyval);
    if (ev) {
        wpe_view_event(wv, ev);
        wpe_event_unref(ev);
    }
}

static char *js_quote(const char *text)
{
    GString *out = g_string_new("\"");
    for (const unsigned char *p = (const unsigned char *)text; p && *p; p++) {
        if (*p == '"' || *p == '\\') {
            g_string_append_c(out, '\\');
            g_string_append_c(out, (char)*p);
        } else if (*p == '\n') {
            g_string_append(out, "\\n");
        } else if (*p == '\r') {
            g_string_append(out, "\\r");
        } else if (*p == '\t') {
            g_string_append(out, "\\t");
        } else if (*p < 0x20 || *p == 0x7f) {
            g_string_append_printf(out, "\\u%04x", *p);
        } else {
            g_string_append_c(out, (char)*p);
        }
    }
    g_string_append_c(out, '"');
    return g_string_free(out, FALSE);
}

void camerino_web_insert_text(CamerinoWeb *web, const char *text)
{
    if (!web || !web->view || !text || !*text)
        return;
    char *quoted = js_quote(text);
    char *script = g_strdup_printf(
        "(function(){var t=%s;"
        "try{if(document.execCommand&&document.execCommand('insertText',false,t))return;}catch(e){}"
        "var el=document.activeElement;"
        "if(el&&(el.tagName==='INPUT'||el.tagName==='TEXTAREA')){"
        "var s=el.selectionStart,e=el.selectionEnd;"
        "if(typeof s==='number'&&typeof e==='number'){"
        "el.value=el.value.slice(0,s)+t+el.value.slice(e);"
        "el.selectionStart=el.selectionEnd=s+t.length;"
        "el.dispatchEvent(new Event('input',{bubbles:true}));return;}}"
        "var sel=window.getSelection();"
        "if(sel&&sel.rangeCount){var r=sel.getRangeAt(0);r.deleteContents();"
        "var n=document.createTextNode(t);r.insertNode(n);r.setStartAfter(n);r.collapse(true);"
        "sel.removeAllRanges();sel.addRange(r);}"
        "})();",
        quoted);
    webkit_web_view_evaluate_javascript(web->view, script, -1, NULL, NULL, NULL, NULL, NULL);
    g_free(quoted);
    g_free(script);
}

void camerino_web_script_dialog_response(CamerinoWeb *web, int id, int confirmed,
                                         const char *text)
{
    PendingEntry *entry = take_pending(web, id, PENDING_SCRIPT_DIALOG);
    if (!entry)
        return;
    WebKitScriptDialog *dialog = entry->obj;
    if (dialog) {
        WebKitScriptDialogType type = webkit_script_dialog_get_dialog_type(dialog);
        if (type == WEBKIT_SCRIPT_DIALOG_CONFIRM ||
            type == WEBKIT_SCRIPT_DIALOG_BEFORE_UNLOAD_CONFIRM) {
            webkit_script_dialog_confirm_set_confirmed(dialog, confirmed ? TRUE : FALSE);
        } else if (type == WEBKIT_SCRIPT_DIALOG_PROMPT) {
            webkit_script_dialog_prompt_set_text(dialog, confirmed ? (text ? text : "") : NULL);
        }
        webkit_script_dialog_close(dialog);
        webkit_script_dialog_unref(dialog);
    }
    g_free(entry);
}

void camerino_web_auth_response(CamerinoWeb *web, int id, int use_credentials,
                                const char *username, const char *password)
{
    PendingEntry *entry = take_pending(web, id, PENDING_AUTH);
    if (!entry)
        return;
    WebKitAuthenticationRequest *request = entry->obj;
    if (request) {
        if (use_credentials) {
            WebKitCredential *credential = webkit_credential_new(
                username ? username : "", password ? password : "",
                WEBKIT_CREDENTIAL_PERSISTENCE_FOR_SESSION);
            webkit_authentication_request_authenticate(request, credential);
            webkit_credential_free(credential);
        } else {
            webkit_authentication_request_cancel(request);
        }
        g_object_unref(request);
    }
    g_free(entry);
}

void camerino_web_file_chooser_response(CamerinoWeb *web, int id, const char **files,
                                        int n_files)
{
    PendingEntry *entry = take_pending(web, id, PENDING_FILE_CHOOSER);
    if (!entry)
        return;
    WebKitFileChooserRequest *request = entry->obj;
    if (request) {
        if (files && n_files > 0) {
            webkit_file_chooser_request_select_files(request, files);
        } else {
            webkit_file_chooser_request_cancel(request);
        }
        g_object_unref(request);
    }
    g_free(entry);
}

void camerino_web_clear_data(void)
{
    if (!g_session || g_clear_pending)
        return;
    g_clear_pending = TRUE;
    g_clear_done = FALSE;
    WebKitWebsiteDataManager *manager =
        webkit_network_session_get_website_data_manager(g_session);
    if (!manager) {
        g_clear_pending = FALSE;
        g_clear_done = TRUE;
        return;
    }
    webkit_website_data_manager_clear(manager, WEBKIT_WEBSITE_DATA_ALL, 0, NULL,
                                      on_data_cleared, NULL);
}

int camerino_web_poll_data_cleared(void)
{
    if (g_clear_done) {
        g_clear_done = FALSE;
        return 1;
    }
    return 0;
}

void camerino_web_set_clipboard_text(const char *text)
{
    g_free(g_clipboard_text);
    g_clipboard_text = g_strdup(text ? text : "");
    if (!g_clipboard_obj)
        return;
    GPtrArray *formats = g_ptr_array_new_null_terminated(3, NULL, TRUE);
    g_ptr_array_add(formats, (gpointer)"text/plain;charset=utf-8");
    g_ptr_array_add(formats, (gpointer)"text/plain");
    g_ptr_array_add(formats, (gpointer)"UTF8_STRING");
    WPEClipboardClass *klass = WPE_CLIPBOARD_GET_CLASS(g_clipboard_obj);
    if (klass && klass->changed)
        klass->changed(g_clipboard_obj, formats, FALSE, NULL);
    g_ptr_array_unref(formats);
}

char *camerino_web_take_clipboard_write(void)
{
    char *text = g_clipboard_write;
    g_clipboard_write = NULL;
    return text;
}

void camerino_web_free_string(char *str)
{
    g_free(str);
}

void camerino_web_destroy(CamerinoWeb *web)
{
    if (!web)
        return;
    if (web->pending) {
        g_hash_table_destroy(web->pending);
        web->pending = NULL;
    }
    if (web->view)
        g_object_unref(web->view);
    free(web);
}
