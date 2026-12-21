#define _GNU_SOURCE
#include <cairo.h>
#include <gdk-pixbuf/gdk-pixbuf.h>
#include <glib.h>
#include <pango/pangocairo.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int parse_hex_color(const char *hex, double *r, double *g, double *b, double *a)
{
    *r = 1.0; *g = 1.0; *b = 1.0; *a = 1.0;
    if (!hex)
        return 0;
    while (*hex == ' ' || *hex == '\t')
        hex++;
    if (*hex == '#')
        hex++;
    size_t len = strlen(hex);
    if (len < 6)
        return 0;
    unsigned int v = 0;
    if (sscanf(hex, "%6x", &v) != 1)
        return 0;
    *r = ((v >> 16) & 0xff) / 255.0;
    *g = ((v >> 8) & 0xff) / 255.0;
    *b = (v & 0xff) / 255.0;
    if (len >= 8) {
        unsigned int av = 0;
        if (sscanf(hex + 6, "%2x", &av) == 1)
            *a = (av & 0xff) / 255.0;
    }
    return 1;
}

int camerino_render_text(const char *text, const char *font_family, float font_size,
                         const char *color_hex, float max_width,
                         uint8_t **out_bgra, int *out_w, int *out_h)
{
    if (!out_bgra || !out_w || !out_h)
        return 0;
    *out_bgra = NULL;
    *out_w = 0;
    *out_h = 0;
    if (!text)
        text = "";
    if (!font_family || !*font_family)
        font_family = "Sans";
    if (font_size <= 0.0f)
        font_size = 16.0f;

    double cr_r, cr_g, cr_b, cr_a;
    parse_hex_color(color_hex, &cr_r, &cr_g, &cr_b, &cr_a);

    cairo_surface_t *tmp_surf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 1, 1);
    cairo_t *tmp_cr = cairo_create(tmp_surf);
    PangoLayout *layout = pango_cairo_create_layout(tmp_cr);
    PangoFontDescription *desc = pango_font_description_new();
    pango_font_description_set_family(desc, font_family);
    pango_font_description_set_absolute_size(desc, font_size * PANGO_SCALE);
    pango_layout_set_font_description(layout, desc);
    if (max_width > 0.0f) {
        pango_layout_set_width(layout, (int)(max_width * PANGO_SCALE));
        pango_layout_set_wrap(layout, PANGO_WRAP_WORD_CHAR);
    }
    pango_layout_set_text(layout, text, -1);
    int w = 0, h = 0;
    pango_layout_get_pixel_size(layout, &w, &h);
    if (w < 1)
        w = 1;
    if (h < 1)
        h = 1;
    int pad = 2;
    int rw = w + pad * 2;
    int rh = h + pad * 2;

    cairo_destroy(tmp_cr);
    cairo_surface_destroy(tmp_surf);

    cairo_surface_t *surf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, rw, rh);
    if (cairo_surface_status(surf) != CAIRO_STATUS_SUCCESS) {
        cairo_surface_destroy(surf);
        pango_font_description_free(desc);
        g_object_unref(layout);
        return 0;
    }
    cairo_t *cr = cairo_create(surf);
    cairo_set_source_rgba(cr, cr_r, cr_g, cr_b, cr_a);
    cairo_move_to(cr, pad, pad);
    pango_cairo_show_layout(cr, layout);
    cairo_surface_flush(surf);

    int stride = cairo_image_surface_get_stride(surf);
    const uint8_t *src = cairo_image_surface_get_data(surf);
    uint8_t *dst = malloc((size_t)rw * (size_t)rh * 4);
    if (!dst) {
        cairo_destroy(cr);
        cairo_surface_destroy(surf);
        pango_font_description_free(desc);
        g_object_unref(layout);
        return 0;
    }
    for (int y = 0; y < rh; y++)
        memcpy(dst + (size_t)y * (size_t)rw * 4, src + (size_t)y * (size_t)stride, (size_t)rw * 4);

    cairo_destroy(cr);
    cairo_surface_destroy(surf);
    pango_font_description_free(desc);
    g_object_unref(layout);

    *out_bgra = dst;
    *out_w = rw;
    *out_h = rh;
    return 1;
}

int camerino_load_image_rgba(const char *path, uint8_t **out_rgba, int *out_w, int *out_h)
{
    if (!out_rgba || !out_w || !out_h)
        return 0;
    *out_rgba = NULL;
    *out_w = 0;
    *out_h = 0;
    if (!path || !*path)
        return 0;
    GError *err = NULL;
    GdkPixbuf *pb = gdk_pixbuf_new_from_file(path, &err);
    if (!pb) {
        if (err)
            g_error_free(err);
        return 0;
    }
    int w = gdk_pixbuf_get_width(pb);
    int h = gdk_pixbuf_get_height(pb);
    int n = gdk_pixbuf_get_n_channels(pb);
    int stride = gdk_pixbuf_get_rowstride(pb);
    const guchar *pixels = gdk_pixbuf_read_pixels(pb);
    uint8_t *dst = malloc((size_t)w * (size_t)h * 4);
    if (!dst) {
        g_object_unref(pb);
        return 0;
    }
    for (int y = 0; y < h; y++) {
        const guchar *row = pixels + (size_t)y * (size_t)stride;
        uint8_t *out = dst + (size_t)y * (size_t)w * 4;
        for (int x = 0; x < w; x++) {
            out[x * 4 + 0] = row[x * n + 0];
            out[x * 4 + 1] = row[x * n + 1];
            out[x * 4 + 2] = row[x * n + 2];
            out[x * 4 + 3] = n >= 4 ? row[x * n + 3] : 255;
        }
    }
    g_object_unref(pb);
    *out_rgba = dst;
    *out_w = w;
    *out_h = h;
    return 1;
}

int camerino_decode_image_memory(const uint8_t *data, size_t len, uint8_t **out_rgba, int *out_w, int *out_h)
{
    if (!out_rgba || !out_w || !out_h)
        return 0;
    *out_rgba = NULL;
    *out_w = 0;
    *out_h = 0;
    if (!data || len == 0)
        return 0;
    GdkPixbufLoader *loader = gdk_pixbuf_loader_new();
    GError *err = NULL;
    if (!gdk_pixbuf_loader_write(loader, data, len, &err)) {
        if (err)
            g_error_free(err);
        g_object_unref(loader);
        return 0;
    }
    if (!gdk_pixbuf_loader_close(loader, &err)) {
        if (err)
            g_error_free(err);
        g_object_unref(loader);
        return 0;
    }
    GdkPixbuf *pb = gdk_pixbuf_loader_get_pixbuf(loader);
    if (!pb) {
        g_object_unref(loader);
        return 0;
    }
    int w = gdk_pixbuf_get_width(pb);
    int h = gdk_pixbuf_get_height(pb);
    int n = gdk_pixbuf_get_n_channels(pb);
    int stride = gdk_pixbuf_get_rowstride(pb);
    const guchar *pixels = gdk_pixbuf_read_pixels(pb);
    uint8_t *dst = malloc((size_t)w * (size_t)h * 4);
    if (!dst) {
        g_object_unref(loader);
        return 0;
    }
    for (int y = 0; y < h; y++) {
        const guchar *row = pixels + (size_t)y * (size_t)stride;
        uint8_t *out = dst + (size_t)y * (size_t)w * 4;
        for (int x = 0; x < w; x++) {
            out[x * 4 + 0] = row[x * n + 0];
            out[x * 4 + 1] = row[x * n + 1];
            out[x * 4 + 2] = row[x * n + 2];
            out[x * 4 + 3] = n >= 4 ? row[x * n + 3] : 255;
        }
    }
    g_object_unref(loader);
    *out_rgba = dst;
    *out_w = w;
    *out_h = h;
    return 1;
}

void camerino_free_buf(void *p)
{
    free(p);
}
