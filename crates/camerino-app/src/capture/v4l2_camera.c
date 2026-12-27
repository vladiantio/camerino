#define _GNU_SOURCE
#include "v4l2_camera.h"

#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

static void set_err(char *errbuf, int errbuf_len, const char *fmt, ...)
{
    if (!errbuf || errbuf_len <= 0)
        return;
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(errbuf, (size_t)errbuf_len, fmt, ap);
    va_end(ap);
}

static int xioctl(int fd, unsigned long request, void *arg)
{
    int res;
    do {
        res = ioctl(fd, request, arg);
    } while (res < 0 && errno == EINTR);
    return res;
}

static void canonical_control_name(uint32_t id, const __u8 *fallback_u8, char *out, size_t out_len)
{
    const char *fallback = (const char *)fallback_u8;
    const char *known = NULL;
    switch (id) {
    case V4L2_CID_BRIGHTNESS: known = "brightness"; break;
    case V4L2_CID_CONTRAST: known = "contrast"; break;
    case V4L2_CID_SATURATION: known = "saturation"; break;
    case V4L2_CID_HUE: known = "hue"; break;
    case V4L2_CID_AUTO_WHITE_BALANCE: known = "white_balance_automatic"; break;
    case V4L2_CID_GAMMA: known = "gamma"; break;
    case V4L2_CID_GAIN: known = "gain"; break;
    case V4L2_CID_POWER_LINE_FREQUENCY: known = "power_line_frequency"; break;
    case V4L2_CID_WHITE_BALANCE_TEMPERATURE: known = "white_balance_temperature"; break;
    case V4L2_CID_SHARPNESS: known = "sharpness"; break;
    case V4L2_CID_BACKLIGHT_COMPENSATION: known = "backlight_compensation"; break;
    case V4L2_CID_EXPOSURE_AUTO: known = "auto_exposure"; break;
    case V4L2_CID_EXPOSURE_ABSOLUTE: known = "exposure_time_absolute"; break;
    case V4L2_CID_EXPOSURE_AUTO_PRIORITY: known = "exposure_dynamic_framerate"; break;
    case V4L2_CID_FOCUS_ABSOLUTE: known = "focus_absolute"; break;
    case V4L2_CID_FOCUS_AUTO: known = "focus_automatic_continuous"; break;
    case V4L2_CID_ZOOM_ABSOLUTE: known = "zoom_absolute"; break;
    case V4L2_CID_ZOOM_CONTINUOUS: known = "zoom_continuous"; break;
    default: break;
    }
    if (known) {
        snprintf(out, out_len, "%s", known);
        return;
    }
    size_t j = 0;
    if (fallback) {
        for (size_t i = 0; fallback[i] && j + 1 < out_len; i++) {
            unsigned char ch = (unsigned char)fallback[i];
            if (ch >= 'A' && ch <= 'Z')
                ch = (unsigned char)(ch - 'A' + 'a');
            if ((ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9')) {
                out[j++] = (char)ch;
            } else if (j > 0 && out[j - 1] != '_') {
                out[j++] = '_';
            }
        }
        if (j > 0 && out[j - 1] == '_')
            j--;
    }
    out[j] = '\0';
}

static int query_controls(int fd,
                          struct camerino_v4l2_control *controls, int max_controls,
                          int *control_count,
                          struct camerino_v4l2_menu_item *menu, int max_menu,
                          int *menu_count)
{
    int count = 0;
    int mcount = 0;
    uint32_t next_id = V4L2_CTRL_FLAG_NEXT_CTRL;

    while (count < max_controls) {
        struct v4l2_queryctrl qc;
        memset(&qc, 0, sizeof(qc));
        qc.id = next_id;
        if (xioctl(fd, VIDIOC_QUERYCTRL, &qc) < 0)
            break;
        next_id = qc.id | V4L2_CTRL_FLAG_NEXT_CTRL;

        if (qc.flags & V4L2_CTRL_FLAG_DISABLED)
            continue;
        if (qc.flags & V4L2_CTRL_FLAG_READ_ONLY)
            continue;

        int kind = -1;
        switch (qc.type) {
        case V4L2_CTRL_TYPE_INTEGER:
            if (qc.maximum > qc.minimum && qc.step > 0)
                kind = CAMERINO_V4L2_CTRL_INTEGER;
            break;
        case V4L2_CTRL_TYPE_BOOLEAN:
            kind = CAMERINO_V4L2_CTRL_BOOLEAN;
            break;
        case V4L2_CTRL_TYPE_MENU:
            kind = CAMERINO_V4L2_CTRL_MENU;
            break;
        default:
            break;
        }
        if (kind < 0)
            continue;

        struct camerino_v4l2_control *out = &controls[count];
        memset(out, 0, sizeof(*out));
        out->id = qc.id;
        out->kind = kind;
        out->min = qc.minimum;
        out->max = qc.maximum;
        out->step = qc.step > 0 ? qc.step : 1;
        out->default_value = qc.default_value;
        out->current_value = qc.default_value;
        canonical_control_name(qc.id, qc.name, out->name, sizeof(out->name));

        if (kind == CAMERINO_V4L2_CTRL_MENU) {
            out->menu_start = mcount;
            for (int i = qc.minimum; i <= qc.maximum && mcount < max_menu; i++) {
                struct v4l2_querymenu qm;
                memset(&qm, 0, sizeof(qm));
                qm.id = qc.id;
                qm.index = (uint32_t)i;
                if (xioctl(fd, VIDIOC_QUERYMENU, &qm) < 0)
                    continue;
                struct camerino_v4l2_menu_item *item = &menu[mcount++];
                item->value = (int64_t)qm.index;
                snprintf(item->label, sizeof(item->label), "%s", (const char *)qm.name);
            }
            out->menu_count = mcount - out->menu_start;
        }

        struct v4l2_control ctrl;
        memset(&ctrl, 0, sizeof(ctrl));
        ctrl.id = qc.id;
        if (xioctl(fd, VIDIOC_G_CTRL, &ctrl) == 0)
            out->current_value = ctrl.value;

        count++;
    }

    *control_count = count;
    *menu_count = mcount;
    return 0;
}

static struct camerino_v4l2_format *find_or_add_format(struct camerino_v4l2_format *formats,
                                                       int *format_count, int max_formats,
                                                       uint32_t width, uint32_t height)
{
    for (int i = 0; i < *format_count; i++) {
        if (formats[i].width == width && formats[i].height == height)
            return &formats[i];
    }
    if (*format_count >= max_formats)
        return NULL;
    struct camerino_v4l2_format *f = &formats[(*format_count)++];
    memset(f, 0, sizeof(*f));
    f->width = width;
    f->height = height;
    return f;
}

static void add_fps(struct camerino_v4l2_format *f, uint32_t fps)
{
    if (fps == 0 || f->fps_count >= CAMERINO_V4L2_MAX_FPS)
        return;
    for (int i = 0; i < f->fps_count; i++) {
        if (f->fps[i] == fps)
            return;
    }
    f->fps[f->fps_count++] = fps;
}

static int query_formats(int fd,
                         struct camerino_v4l2_format *formats, int max_formats,
                         int *format_count)
{
    int fcount = 0;
    struct v4l2_fmtdesc fdsc;
    memset(&fdsc, 0, sizeof(fdsc));
    fdsc.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;

    for (fdsc.index = 0; xioctl(fd, VIDIOC_ENUM_FMT, &fdsc) == 0; fdsc.index++) {
        struct v4l2_frmsizeenum fs;
        memset(&fs, 0, sizeof(fs));
        fs.pixel_format = fdsc.pixelformat;

        for (fs.index = 0; xioctl(fd, VIDIOC_ENUM_FRAMESIZES, &fs) == 0; fs.index++) {
            if (fs.type != V4L2_FRMSIZE_TYPE_DISCRETE)
                continue;
            uint32_t w = fs.discrete.width;
            uint32_t h = fs.discrete.height;
            if (w == 0 || h == 0)
                continue;
            struct camerino_v4l2_format *fmt = find_or_add_format(formats, &fcount, max_formats, w, h);
            if (!fmt)
                continue;

            struct v4l2_frmivalenum fi;
            memset(&fi, 0, sizeof(fi));
            fi.pixel_format = fdsc.pixelformat;
            fi.width = w;
            fi.height = h;
            for (fi.index = 0; xioctl(fd, VIDIOC_ENUM_FRAMEINTERVALS, &fi) == 0; fi.index++) {
                uint32_t fps = 0;
                if (fi.type == V4L2_FRMIVAL_TYPE_DISCRETE) {
                    uint32_t num = fi.discrete.numerator;
                    uint32_t den = fi.discrete.denominator;
                    if (num > 0)
                        fps = (den + num / 2) / num;
                } else {
                    fps = 30;
                }
                add_fps(fmt, fps);
            }
        }
    }

    *format_count = fcount;
    return 0;
}

int camerino_v4l2_query(const char *device,
                        struct camerino_v4l2_control *controls, int max_controls,
                        int *control_count,
                        struct camerino_v4l2_menu_item *menu, int max_menu,
                        int *menu_count,
                        struct camerino_v4l2_format *formats, int max_formats,
                        int *format_count,
                        char *errbuf, int errbuf_len)
{
    if (errbuf && errbuf_len > 0)
        errbuf[0] = '\0';
    if (control_count)
        *control_count = 0;
    if (menu_count)
        *menu_count = 0;
    if (format_count)
        *format_count = 0;
    if (!device || !*device) {
        set_err(errbuf, errbuf_len, "No camera device path");
        return -1;
    }

    int fd = open(device, O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        set_err(errbuf, errbuf_len, "Failed to open %s: %s", device, strerror(errno));
        return -1;
    }

    int cc = 0, mc = 0, fc = 0;
    query_controls(fd, controls, max_controls, &cc, menu, max_menu, &mc);
    query_formats(fd, formats, max_formats, &fc);
    close(fd);

    if (control_count)
        *control_count = cc;
    if (menu_count)
        *menu_count = mc;
    if (format_count)
        *format_count = fc;
    return 0;
}

struct apply_ctrl_info {
    uint32_t id;
    int kind;
    int64_t min;
    int64_t max;
    int64_t step;
    char name[CAMERINO_V4L2_NAME_LEN];
};

static int collect_ctrl_info(int fd, struct apply_ctrl_info *out, int max)
{
    int count = 0;
    uint32_t next_id = V4L2_CTRL_FLAG_NEXT_CTRL;
    while (count < max) {
        struct v4l2_queryctrl qc;
        memset(&qc, 0, sizeof(qc));
        qc.id = next_id;
        if (xioctl(fd, VIDIOC_QUERYCTRL, &qc) < 0)
            break;
        next_id = qc.id | V4L2_CTRL_FLAG_NEXT_CTRL;
        if (qc.flags & V4L2_CTRL_FLAG_DISABLED)
            continue;
        struct apply_ctrl_info *ci = &out[count++];
        memset(ci, 0, sizeof(*ci));
        ci->id = qc.id;
        ci->kind = (int)qc.type;
        ci->min = qc.minimum;
        ci->max = qc.maximum;
        ci->step = qc.step > 0 ? qc.step : 1;
        canonical_control_name(qc.id, qc.name, ci->name, sizeof(ci->name));
    }
    return count;
}

static int apply_one(int fd, const struct apply_ctrl_info *infos, int n_infos,
                     const char *name, int64_t value,
                     char *errbuf, int errbuf_len)
{
    const struct apply_ctrl_info *ci = NULL;
    for (int i = 0; i < n_infos; i++) {
        if (strcmp(infos[i].name, name) == 0) {
            ci = &infos[i];
            break;
        }
    }
    if (!ci)
        return 0;

    int64_t v = value;
    if (v < ci->min)
        v = ci->min;
    if (v > ci->max)
        v = ci->max;
    if (ci->kind == V4L2_CTRL_TYPE_INTEGER && ci->step > 1 && v > ci->min) {
        v = ci->min + ((v - ci->min) / ci->step) * ci->step;
        if (v > ci->max)
            v = ci->max;
    }

    /* uvcvideo rejects inactive controls (e.g. exposure time while auto exposure
     * is active) with EACCES. Re-query flags because earlier auto-flag writes in
     * this same call can change whether a dependent control is active. */
    struct v4l2_queryctrl qc;
    memset(&qc, 0, sizeof(qc));
    qc.id = ci->id;
    if (xioctl(fd, VIDIOC_QUERYCTRL, &qc) == 0 &&
        (qc.flags & (V4L2_CTRL_FLAG_DISABLED | V4L2_CTRL_FLAG_INACTIVE)))
        return 0;

    struct v4l2_control ctrl;
    memset(&ctrl, 0, sizeof(ctrl));
    ctrl.id = ci->id;
    ctrl.value = (int32_t)v;
    if (xioctl(fd, VIDIOC_S_CTRL, &ctrl) < 0) {
        if (errno == EBUSY)
            return 0; /* Dependent control while its auto mode is active. */
        if (errno == EACCES) {
            memset(&qc, 0, sizeof(qc));
            qc.id = ci->id;
            if (xioctl(fd, VIDIOC_QUERYCTRL, &qc) == 0 &&
                (qc.flags & (V4L2_CTRL_FLAG_DISABLED | V4L2_CTRL_FLAG_INACTIVE)))
                return 0;
        }
        set_err(errbuf, errbuf_len, "Failed to set %s=%lld: %s", name, (long long)v,
                strerror(errno));
        return -1;
    }
    return 0;
}

static int is_auto_control(const char *name)
{
    return strcmp(name, "white_balance_automatic") == 0 ||
           strcmp(name, "auto_exposure") == 0 ||
           strcmp(name, "focus_automatic_continuous") == 0;
}

int camerino_v4l2_apply(const char *device,
                        const char *const *names,
                        const int64_t *values,
                        int count,
                        char *errbuf, int errbuf_len)
{
    if (errbuf && errbuf_len > 0)
        errbuf[0] = '\0';
    if (!device || !*device) {
        set_err(errbuf, errbuf_len, "No camera device path");
        return -1;
    }
    int fd = open(device, O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        set_err(errbuf, errbuf_len, "Failed to open %s: %s", device, strerror(errno));
        return -1;
    }

    struct apply_ctrl_info infos[128];
    int n_infos = collect_ctrl_info(fd, infos, 128);
    int failed = 0;

    /* Auto flags first so manual dependent values can be applied when auto is off. */
    for (int pass = 0; pass < 2 && !failed; pass++) {
        for (int i = 0; i < count; i++) {
            if (!names[i])
                continue;
            int is_auto = is_auto_control(names[i]);
            if ((pass == 0) != (is_auto != 0))
                continue;
            if (apply_one(fd, infos, n_infos, names[i], values[i], errbuf, errbuf_len) < 0) {
                failed = 1;
                break;
            }
        }
    }
    close(fd);
    return failed ? -1 : 0;
}
