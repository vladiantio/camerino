#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <pipewire/pipewire.h>
#include <spa/buffer/buffer.h>
#include <spa/param/buffers.h>
#include <spa/param/video/format-utils.h>
#include <spa/param/video/raw.h>
#include <spa/pod/builder.h>
#include <spa/pod/pod.h>

typedef void (*CamerinoCaptureCb)(void *user, const uint8_t *data, int width, int height, int stride, uint32_t fourcc);
typedef void (*CamerinoCaptureDmaCb)(void *user, int fd, int width, int height, int stride,
                                     uint32_t offset, uint32_t drm_fourcc, uint64_t modifier);

struct CamerinoCapture {
    struct pw_main_loop *loop;
    pthread_t thread;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_stream *stream;
    struct spa_hook stream_listener;
    int width;
    int height;
    uint32_t format;
    uint64_t modifier;
    int mjpg;
    int have_format;
    CamerinoCaptureCb cb;
    CamerinoCaptureDmaCb dma_cb;
    void *user;
    int last_error;
};

struct camerino_video_node {
    uint32_t id;
    char name[160];
    char description[200];
    char path[256];
};

static pthread_once_t g_pw_once = PTHREAD_ONCE_INIT;

static void pw_init_once(void)
{
    pw_init(NULL, NULL);
}

static void on_state_changed(void *data, enum pw_stream_state old, enum pw_stream_state state, const char *error)
{
    (void)old;
    struct CamerinoCapture *c = data;
    if (state == PW_STREAM_STATE_ERROR) {
        c->last_error = 1;
        fprintf(stderr, "camerino: pipewire capture error: %s\n", error ? error : "unknown");
    }
}

static void on_param_changed(void *data, uint32_t id, const struct spa_pod *param)
{
    struct CamerinoCapture *c = data;
    if (id != SPA_PARAM_Format || !param)
        return;
    struct spa_video_info info = {0};
    if (spa_format_video_parse(param, &info) < 0)
        return;
    if (info.media_type != SPA_MEDIA_TYPE_video)
        return;
    if (info.media_subtype == SPA_MEDIA_SUBTYPE_raw) {
        c->width = (int)info.info.raw.size.width;
        c->height = (int)info.info.raw.size.height;
        c->format = info.info.raw.format;
        c->modifier = info.info.raw.modifier;
        c->mjpg = 0;
        c->have_format = 1;
    } else if (info.media_subtype == SPA_MEDIA_SUBTYPE_mjpg) {
        c->width = (int)info.info.mjpg.size.width;
        c->height = (int)info.info.mjpg.size.height;
        c->format = 0;
        c->mjpg = 1;
        c->have_format = 1;
    } else {
        return;
    }
}

static int data_type_is(uint32_t type, uint32_t expected)
{
    return type == expected || type == (1u << expected);
}

static uint32_t spa_format_to_drm(uint32_t format)
{
    switch (format) {
    case SPA_VIDEO_FORMAT_BGRx:
        return 0x34325258u; /* DRM_FORMAT_XRGB8888 */
    case SPA_VIDEO_FORMAT_BGRA:
        return 0x34325241u; /* DRM_FORMAT_ARGB8888 */
    case SPA_VIDEO_FORMAT_RGBx:
        return 0x34324258u; /* DRM_FORMAT_XBGR8888 */
    case SPA_VIDEO_FORMAT_RGBA:
        return 0x34324241u; /* DRM_FORMAT_ABGR8888 */
    default:
        return 0;
    }
}

static void on_process(void *data)
{
    struct CamerinoCapture *c = data;
    while (1) {
        struct pw_buffer *b = pw_stream_dequeue_buffer(c->stream);
        if (!b)
            break;
        struct spa_data *d = &b->buffer->datas[0];
        if (c->have_format && c->width > 0 && c->height > 0) {
            if (c->mjpg) {
                if (d->data && c->cb) {
                    uint32_t size = d->chunk ? d->chunk->size : 0;
                    if (size > 0)
                        c->cb(c->user, (const uint8_t *)d->data, c->width, c->height, (int)size, 2);
                }
            } else if (data_type_is(d->type, SPA_DATA_DmaBuf)) {
                uint32_t drm = spa_format_to_drm(c->format);
                if (d->fd >= 0 && drm != 0 && c->dma_cb) {
                    uint32_t stride = (uint32_t)c->width * 4;
                    uint32_t offset = 0;
                    if (d->chunk) {
                        if (d->chunk->stride > 0)
                            stride = (uint32_t)d->chunk->stride;
                        offset = d->chunk->offset;
                    }
                    c->dma_cb(c->user, (int)d->fd, c->width, c->height, (int)stride,
                              offset, drm, c->modifier);
                }
            } else if (d->data && c->cb) {
                uint32_t stride = (uint32_t)c->width * 4;
                uint32_t offset = 0;
                if (d->chunk) {
                    if (d->chunk->stride > 0)
                        stride = (uint32_t)d->chunk->stride;
                    offset = d->chunk->offset;
                }
                const uint8_t *p = (const uint8_t *)d->data + offset;
                int max_len = (int)(b->buffer->datas[0].maxsize > offset ? b->buffer->datas[0].maxsize - offset : 0);
                int min_len = (int)(stride * (uint32_t)(c->height - 1) + (uint32_t)c->width * 4);
                if (max_len >= min_len && min_len > 0) {
                    uint32_t fmt = (c->format == SPA_VIDEO_FORMAT_RGBA || c->format == SPA_VIDEO_FORMAT_RGBx) ? 1u : 0u;
                    c->cb(c->user, p, c->width, c->height, (int)stride, fmt);
                }
            }
        }
        pw_stream_queue_buffer(c->stream, b);
    }
}

static const struct pw_stream_events g_stream_events = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = on_state_changed,
    .param_changed = on_param_changed,
    .process = on_process,
};

static void *capture_loop_thread(void *arg)
{
    struct CamerinoCapture *c = arg;
    pw_main_loop_run(c->loop);
    return NULL;
}

static const struct spa_pod *push_raw_format(struct spa_pod_builder *b, uint32_t format,
                                             const struct spa_rectangle *def_size,
                                             const struct spa_rectangle *min_size,
                                             const struct spa_rectangle *max_size,
                                             const struct spa_fraction *def_fps,
                                             const struct spa_fraction *min_fps,
                                             const struct spa_fraction *max_fps,
                                             const uint64_t *modifiers, int n_modifiers)
{
    struct spa_pod_frame f;
    struct spa_pod_frame cf;
    spa_pod_builder_push_object(b, &f, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
    spa_pod_builder_add(b,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_Id(format),
        SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(def_size, min_size, max_size),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_CHOICE_RANGE_Fraction(def_fps, min_fps, max_fps),
        NULL);
    if (modifiers && n_modifiers > 0) {
        uint32_t flags = SPA_POD_PROP_FLAG_MANDATORY;
        if (n_modifiers > 1)
            flags |= SPA_POD_PROP_FLAG_DONT_FIXATE;
        spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_modifier, flags);
        spa_pod_builder_push_choice(b, &cf, SPA_CHOICE_Enum, 0);
        spa_pod_builder_long(b, (int64_t)modifiers[0]);
        for (int i = 0; i < n_modifiers; i++)
            spa_pod_builder_long(b, (int64_t)modifiers[i]);
        spa_pod_builder_pop(b, &cf);
    }
    return spa_pod_builder_pop(b, &f);
}

struct CamerinoCapture *camerino_pw_capture_start(int remote_fd, int target_id, const char *target_object,
                                                  const uint64_t *modifiers, int n_modifiers,
                                                  int width_hint, int height_hint,
                                                  int fixed_width, int fixed_height, int fixed_fps,
                                                  CamerinoCaptureCb cb, CamerinoCaptureDmaCb dma_cb,
                                                  void *user, char *errbuf, int errbuf_len)
{
    pthread_once(&g_pw_once, pw_init_once);
    if (errbuf && errbuf_len > 0)
        errbuf[0] = '\0';
    if (width_hint <= 0)
        width_hint = 1920;
    if (height_hint <= 0)
        height_hint = 1080;
    int pin_size = fixed_width > 0 && fixed_height > 0;
    int pin_fps = fixed_fps > 0;
    if (pin_size) {
        width_hint = fixed_width;
        height_hint = fixed_height;
    }

    struct CamerinoCapture *c = calloc(1, sizeof(*c));
    if (!c)
        return NULL;
    c->cb = cb;
    c->dma_cb = dma_cb;
    c->user = user;
    c->loop = pw_main_loop_new(NULL);
    if (!c->loop) {
        if (errbuf) snprintf(errbuf, errbuf_len, "pw_main_loop_new failed");
        free(c);
        return NULL;
    }
    c->context = pw_context_new(pw_main_loop_get_loop(c->loop), NULL, 0);
    if (!c->context) {
        if (errbuf) snprintf(errbuf, errbuf_len, "pw_context_new failed");
        pw_main_loop_destroy(c->loop);
        free(c);
        return NULL;
    }
    if (remote_fd >= 0) {
        int fd = fcntl(remote_fd, F_DUPFD_CLOEXEC, 0);
        if (fd < 0) {
            if (errbuf) snprintf(errbuf, errbuf_len, "dup portal fd failed");
            pw_context_destroy(c->context);
            pw_main_loop_destroy(c->loop);
            free(c);
            return NULL;
        }
        c->core = pw_context_connect_fd(c->context, fd, NULL, 0);
    } else {
        c->core = pw_context_connect(c->context, NULL, 0);
    }
    if (!c->core) {
        if (errbuf) snprintf(errbuf, errbuf_len, "failed to connect to PipeWire");
        pw_context_destroy(c->context);
        pw_main_loop_destroy(c->loop);
        free(c);
        return NULL;
    }
    struct pw_properties *props = pw_properties_new(
        PW_KEY_MEDIA_TYPE, "Video",
        PW_KEY_MEDIA_CATEGORY, "Capture",
        PW_KEY_MEDIA_ROLE, "Screen",
        PW_KEY_NODE_NAME, "camerino-capture",
        PW_KEY_CLIENT_NAME, "Camerino",
        NULL);
    if (target_object && *target_object)
        pw_properties_set(props, PW_KEY_TARGET_OBJECT, target_object);
    c->stream = pw_stream_new(c->core, "camerino-capture", props);
    if (!c->stream) {
        if (errbuf) snprintf(errbuf, errbuf_len, "pw_stream_new failed");
        pw_core_disconnect(c->core);
        pw_context_destroy(c->context);
        pw_main_loop_destroy(c->loop);
        free(c);
        return NULL;
    }
    pw_stream_add_listener(c->stream, &c->stream_listener, &g_stream_events, c);

    uint8_t buffer[8192];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
    struct spa_pod_frame f[2];
    const struct spa_pod *params[10];
    int n_params = 0;

    int fps = pin_fps ? fixed_fps : 30;
    struct spa_rectangle def_size = SPA_RECTANGLE((uint32_t)width_hint, (uint32_t)height_hint);
    struct spa_rectangle min_size = pin_size ? def_size : SPA_RECTANGLE(1, 1);
    struct spa_rectangle max_size = pin_size ? def_size : SPA_RECTANGLE(8192, 8192);
    struct spa_fraction def_fps = SPA_FRACTION(fps, 1);
    struct spa_fraction min_fps = pin_fps ? def_fps : SPA_FRACTION(0, 1);
    struct spa_fraction max_fps = pin_fps ? def_fps : SPA_FRACTION(240, 1);

    if (modifiers && n_modifiers > 0) {
        params[n_params++] = push_raw_format(&b, SPA_VIDEO_FORMAT_BGRA,
            &def_size, &min_size, &max_size, &def_fps, &min_fps, &max_fps,
            modifiers, n_modifiers);
        params[n_params++] = push_raw_format(&b, SPA_VIDEO_FORMAT_BGRx,
            &def_size, &min_size, &max_size, &def_fps, &min_fps, &max_fps,
            modifiers, n_modifiers);
    }
    params[n_params++] = push_raw_format(&b, SPA_VIDEO_FORMAT_BGRA,
        &def_size, &min_size, &max_size, &def_fps, &min_fps, &max_fps, NULL, 0);
    params[n_params++] = push_raw_format(&b, SPA_VIDEO_FORMAT_BGRx,
        &def_size, &min_size, &max_size, &def_fps, &min_fps, &max_fps, NULL, 0);
    params[n_params++] = push_raw_format(&b, SPA_VIDEO_FORMAT_RGBA,
        &def_size, &min_size, &max_size, &def_fps, &min_fps, &max_fps, NULL, 0);
    params[n_params++] = push_raw_format(&b, SPA_VIDEO_FORMAT_RGBx,
        &def_size, &min_size, &max_size, &def_fps, &min_fps, &max_fps, NULL, 0);

    spa_pod_builder_push_object(&b, &f[0], SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
    spa_pod_builder_add(&b,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_mjpg),
        SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(&def_size, &min_size, &max_size),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_CHOICE_RANGE_Fraction(&def_fps, &min_fps, &max_fps),
        NULL);
    params[n_params++] = spa_pod_builder_pop(&b, &f[0]);

    spa_pod_builder_push_object(&b, &f[0], SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers);
    spa_pod_builder_add(&b,
        SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 2, 8),
        SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(1),
        SPA_PARAM_BUFFERS_size, SPA_POD_CHOICE_RANGE_Int(0, 0, 2147483647),
        SPA_PARAM_BUFFERS_stride, SPA_POD_CHOICE_RANGE_Int(0, 0, 2147483647),
        SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(
            (1 << SPA_DATA_DmaBuf) | (1 << SPA_DATA_MemFd) | (1 << SPA_DATA_MemPtr)),
        NULL);
    params[n_params++] = spa_pod_builder_pop(&b, &f[0]);

    uint32_t connect_target = target_id > 0 ? (uint32_t)target_id : PW_ID_ANY;
    int res = pw_stream_connect(c->stream, PW_DIRECTION_INPUT, connect_target,
                                PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                                params, (uint32_t)n_params);
    if (res < 0) {
        if (errbuf) snprintf(errbuf, errbuf_len, "pw_stream_connect failed: %s", strerror(-res));
        pw_stream_destroy(c->stream);
        pw_core_disconnect(c->core);
        pw_context_destroy(c->context);
        pw_main_loop_destroy(c->loop);
        free(c);
        return NULL;
    }
    if (pthread_create(&c->thread, NULL, capture_loop_thread, c) != 0) {
        if (errbuf) snprintf(errbuf, errbuf_len, "capture thread failed");
        pw_stream_destroy(c->stream);
        pw_core_disconnect(c->core);
        pw_context_destroy(c->context);
        pw_main_loop_destroy(c->loop);
        free(c);
        return NULL;
    }
    return c;
}

static int quit_loop_invoke(struct spa_loop *loop, bool async, uint32_t seq,
                            const void *data, size_t size, void *user_data)
{
    (void)loop; (void)async; (void)seq; (void)data; (void)size;
    return pw_main_loop_quit((struct pw_main_loop *)user_data);
}

void camerino_pw_capture_stop(struct CamerinoCapture *c)
{
    if (!c)
        return;
    if (c->loop) {
        pw_loop_invoke(pw_main_loop_get_loop(c->loop), quit_loop_invoke, 0, NULL, 0, true, c->loop);
    }
    pthread_join(c->thread, NULL);
    if (c->stream) {
        spa_hook_remove(&c->stream_listener);
        pw_stream_destroy(c->stream);
        c->stream = NULL;
    }
    if (c->core) {
        pw_core_disconnect(c->core);
        c->core = NULL;
    }
    if (c->context) {
        pw_context_destroy(c->context);
        c->context = NULL;
    }
    if (c->loop) {
        pw_main_loop_destroy(c->loop);
        c->loop = NULL;
    }
    free(c);
}

struct list_state {
    struct pw_main_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_registry *registry;
    struct spa_hook registry_listener;
    struct camerino_video_node *out;
    int max;
    int count;
    int done;
    int sync_seq;
};

static void on_global(void *data, uint32_t id, uint32_t permissions, const char *type, uint32_t version, const struct spa_dict *props)
{
    (void)permissions;
    (void)version;
    struct list_state *s = data;
    if (!type || strcmp(type, PW_TYPE_INTERFACE_Node) != 0 || !props)
        return;
    const char *cls = spa_dict_lookup(props, PW_KEY_MEDIA_CLASS);
    if (!cls || strcmp(cls, "Video/Source") != 0)
        return;
    const char *role = spa_dict_lookup(props, PW_KEY_MEDIA_ROLE);
    if (role && strcmp(role, "Camera") != 0) {
        // still include other Video/Source nodes (virtual cameras etc.)
    }
    if (s->count >= s->max)
        return;
    struct camerino_video_node *n = &s->out[s->count];
    memset(n, 0, sizeof(*n));
    n->id = id;
    const char *name = spa_dict_lookup(props, PW_KEY_NODE_NAME);
    const char *desc = spa_dict_lookup(props, PW_KEY_NODE_DESCRIPTION);
    if (!desc)
        desc = spa_dict_lookup(props, PW_KEY_NODE_NICK);
    if (!desc)
        desc = name;
    snprintf(n->name, sizeof(n->name), "%s", name ? name : "");
    snprintf(n->description, sizeof(n->description), "%s", desc ? desc : "");
    const char *opath = spa_dict_lookup(props, PW_KEY_OBJECT_PATH);
    if (!opath)
        opath = "";
    if (strncmp(opath, "v4l2:", 5) == 0)
        opath += 5;
    snprintf(n->path, sizeof(n->path), "%s", opath);
    s->count++;
}

static void on_core_done(void *data, uint32_t id, int seq)
{
    (void)id;
    struct list_state *s = data;
    if (seq == s->sync_seq) {
        s->done = 1;
        pw_main_loop_quit(s->loop);
    }
}

static void on_core_error(void *data, uint32_t id, int seq, int res, const char *message)
{
    (void)data; (void)id; (void)seq; (void)res; (void)message;
}

static const struct pw_registry_events g_registry_events = {
    PW_VERSION_REGISTRY_EVENTS,
    .global = on_global,
};

static const struct pw_core_events g_core_events = {
    PW_VERSION_CORE_EVENTS,
    .done = on_core_done,
    .error = on_core_error,
};

int camerino_pw_list_video_sources(struct camerino_video_node *out, int max)
{
    pthread_once(&g_pw_once, pw_init_once);
    if (!out || max <= 0)
        return 0;
    struct list_state s;
    memset(&s, 0, sizeof(s));
    s.out = out;
    s.max = max;
    s.loop = pw_main_loop_new(NULL);
    if (!s.loop)
        return 0;
    s.context = pw_context_new(pw_main_loop_get_loop(s.loop), NULL, 0);
    if (!s.context) {
        pw_main_loop_destroy(s.loop);
        return 0;
    }
    s.core = pw_context_connect(s.context, NULL, 0);
    if (!s.core) {
        pw_context_destroy(s.context);
        pw_main_loop_destroy(s.loop);
        return 0;
    }
    struct pw_core_events ce = g_core_events;
    spa_zero(s.registry_listener);
    // Core listener for done is added before registry so the initial sync completes.
    struct spa_hook core_listener;
    spa_zero(core_listener);
    pw_core_add_listener(s.core, &core_listener, &ce, &s);
    s.registry = pw_core_get_registry(s.core, PW_VERSION_REGISTRY, 0);
    if (!s.registry) {
        pw_core_disconnect(s.core);
        pw_context_destroy(s.context);
        pw_main_loop_destroy(s.loop);
        return 0;
    }
    pw_registry_add_listener(s.registry, &s.registry_listener, &g_registry_events, &s);
    s.sync_seq = pw_core_sync(s.core, PW_ID_CORE, 0);
    pw_main_loop_run(s.loop);
    spa_hook_remove(&core_listener);
    spa_hook_remove(&s.registry_listener);
    pw_core_disconnect(s.core);
    pw_context_destroy(s.context);
    pw_main_loop_destroy(s.loop);
    return s.count;
}

void camerino_pw_free_err(char *p)
{
    free(p);
}
