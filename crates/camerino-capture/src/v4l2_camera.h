#ifndef CAMERINO_V4L2_CAMERA_H
#define CAMERINO_V4L2_CAMERA_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define CAMERINO_V4L2_MAX_CONTROLS 64
#define CAMERINO_V4L2_MAX_MENU_ITEMS 64
#define CAMERINO_V4L2_MAX_FORMATS 64
#define CAMERINO_V4L2_MAX_FPS 16
#define CAMERINO_V4L2_NAME_LEN 64

enum {
    CAMERINO_V4L2_CTRL_INTEGER = 0,
    CAMERINO_V4L2_CTRL_BOOLEAN = 1,
    CAMERINO_V4L2_CTRL_MENU = 2,
};

struct camerino_v4l2_menu_item {
    int64_t value;
    char label[CAMERINO_V4L2_NAME_LEN];
};

struct camerino_v4l2_control {
    uint32_t id;
    int32_t kind;
    int64_t min;
    int64_t max;
    int64_t step;
    int64_t default_value;
    int64_t current_value;
    int32_t menu_start;
    int32_t menu_count;
    char name[CAMERINO_V4L2_NAME_LEN];
};

struct camerino_v4l2_format {
    uint32_t width;
    uint32_t height;
    int32_t fps_count;
    uint32_t fps[CAMERINO_V4L2_MAX_FPS];
};

int camerino_v4l2_query(const char *device,
                        struct camerino_v4l2_control *controls, int max_controls,
                        int *control_count,
                        struct camerino_v4l2_menu_item *menu, int max_menu,
                        int *menu_count,
                        struct camerino_v4l2_format *formats, int max_formats,
                        int *format_count,
                        char *errbuf, int errbuf_len);

int camerino_v4l2_apply(const char *device,
                        const char *const *names,
                        const int64_t *values,
                        int count,
                        char *errbuf, int errbuf_len);

#ifdef __cplusplus
}
#endif

#endif
