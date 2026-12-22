/* The app windows' shapes and text, with Cairo and Pango. */
#include "native.h"
#include <cairo.h>
#include <math.h>
#include <pango/pangocairo.h>
#include <stdlib.h>
#include <string.h>

struct ss_paint {
    cairo_surface_t *s;
    cairo_t *c;
};

ss_paint *ss_paint_new(int w, int h, double scale) {
    ss_paint *p = calloc(1, sizeof *p);
    if (!p) return NULL;
    p->s = cairo_image_surface_create(CAIRO_FORMAT_RGB24, w, h);
    p->c = cairo_create(p->s);
    if (cairo_status(p->c) != CAIRO_STATUS_SUCCESS) {
        ss_paint_free(p);
        return NULL;
    }
    cairo_scale(p->c, scale, scale);
    return p;
}

void ss_paint_free(ss_paint *p) {
    if (!p) return;
    cairo_destroy(p->c);
    cairo_surface_destroy(p->s);
    free(p);
}

static void ink(cairo_t *c, uint32_t rgb) {
    cairo_set_source_rgb(c, (rgb >> 16 & 255) / 255.0, (rgb >> 8 & 255) / 255.0, (rgb & 255) / 255.0);
}

void ss_paint_clear(ss_paint *p, uint32_t rgb) {
    ink(p->c, rgb);
    cairo_paint(p->c);
}

static void rounded(cairo_t *c, double x, double y, double w, double h, double r) {
    if (r > w / 2) r = w / 2;
    if (r > h / 2) r = h / 2;
    cairo_new_path(c);
    if (r <= 0) {
        cairo_rectangle(c, x, y, w, h);
        return;
    }
    cairo_arc(c, x + w - r, y + r, r, -M_PI / 2, 0);
    cairo_arc(c, x + w - r, y + h - r, r, 0, M_PI / 2);
    cairo_arc(c, x + r, y + h - r, r, M_PI / 2, M_PI);
    cairo_arc(c, x + r, y + r, r, M_PI, 3 * M_PI / 2);
    cairo_close_path(c);
}

void ss_paint_fill(ss_paint *p, double x, double y, double w, double h, double r, uint32_t rgb) {
    rounded(p->c, x, y, w, h, r);
    ink(p->c, rgb);
    cairo_fill(p->c);
}

void ss_paint_stroke(ss_paint *p, double x, double y, double w, double h, double r, uint32_t rgb, double line) {
    rounded(p->c, x + 0.5, y + 0.5, w - 1, h - 1, r);
    ink(p->c, rgb);
    cairo_set_line_width(p->c, line);
    cairo_stroke(p->c);
}

static PangoLayout *layout(cairo_t *c, const char *s, int len, double wrap, double size, int bold) {
    PangoLayout *l = pango_cairo_create_layout(c);
    PangoFontDescription *f = pango_font_description_new();
    pango_font_description_set_family(f, "Sans");
    pango_font_description_set_weight(f, bold ? PANGO_WEIGHT_SEMIBOLD : PANGO_WEIGHT_NORMAL);
    pango_font_description_set_absolute_size(f, size * PANGO_SCALE);
    pango_layout_set_font_description(l, f);
    pango_font_description_free(f);
    pango_layout_set_text(l, s, len);
    if (wrap > 0) {
        pango_layout_set_width(l, (int)(wrap * PANGO_SCALE));
        pango_layout_set_wrap(l, PANGO_WRAP_WORD_CHAR);
    }
    return l;
}

void ss_paint_text(ss_paint *p, const char *s, int len, double x, double y, double wrap, double size, int bold, uint32_t rgb, int draw,
                   double *w, double *h) {
    PangoLayout *l = layout(p->c, s, len, wrap, size, bold);
    PangoRectangle r;
    pango_layout_get_extents(l, NULL, &r);
    *w = (double)r.width / PANGO_SCALE;
    *h = (double)r.height / PANGO_SCALE;
    if (draw) {
        ink(p->c, rgb);
        cairo_move_to(p->c, x, y);
        pango_cairo_show_layout(p->c, l);
    }
    g_object_unref(l);
}

const uint8_t *ss_paint_data(ss_paint *p, int *stride) {
    cairo_surface_flush(p->s);
    *stride = cairo_image_surface_get_stride(p->s);
    return cairo_image_surface_get_data(p->s);
}

/* Tightly packed copy of an ARGB32 surface. */
static uint8_t *copy(cairo_surface_t *s, int w, int h) {
    cairo_surface_flush(s);
    const uint8_t *d = cairo_image_surface_get_data(s);
    int stride = cairo_image_surface_get_stride(s);
    uint8_t *o = d ? malloc((size_t)w * (size_t)h * 4) : NULL;
    for (int y = 0; o && y < h; y++) memcpy(o + (size_t)y * (size_t)w * 4, d + (ptrdiff_t)y * stride, (size_t)w * 4);
    return o;
}

uint8_t *ss_text_image(const char *s, int len, double px, int max_w, int *w, int *h) {
    cairo_surface_t *probe = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 1, 1);
    cairo_t *c = cairo_create(probe);
    PangoLayout *l = layout(c, s, len, 0, px, 0);
    PangoRectangle r;
    pango_layout_get_pixel_extents(l, NULL, &r);
    int pad = (int)(px * 0.7), wide = r.width + 2 * pad;
    if (max_w > 2 * pad + 40 && wide > max_w) {
        pango_layout_set_width(l, (max_w - 2 * pad) * PANGO_SCALE);
        pango_layout_get_pixel_extents(l, NULL, &r);
        wide = max_w;
    }
    *w = wide;
    *h = r.height + pad;
    cairo_surface_t *out = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, *w, *h);
    cairo_t *d = cairo_create(out);
    cairo_set_source_rgba(d, 0, 0, 0, 0.72);
    cairo_paint(d);
    cairo_set_source_rgb(d, 1, 1, 1);
    cairo_move_to(d, pad, pad / 2);
    pango_cairo_update_layout(d, l);
    pango_cairo_show_layout(d, l);
    uint8_t *o = copy(out, *w, *h);
    cairo_destroy(d);
    cairo_surface_destroy(out);
    g_object_unref(l);
    cairo_destroy(c);
    cairo_surface_destroy(probe);
    return o;
}

struct bytes { const uint8_t *p; size_t left; };
static cairo_status_t take(void *user, unsigned char *to, unsigned int n) {
    struct bytes *b = user;
    if (n > b->left) return CAIRO_STATUS_READ_ERROR;
    memcpy(to, b->p, n);
    b->p += n;
    b->left -= n;
    return CAIRO_STATUS_SUCCESS;
}

uint8_t *ss_icon(const uint8_t *png, size_t len, int size) {
    struct bytes b = {png, len};
    cairo_surface_t *in = cairo_image_surface_create_from_png_stream(take, &b);
    uint8_t *o = NULL;
    if (cairo_surface_status(in) == CAIRO_STATUS_SUCCESS && size > 0) {
        cairo_surface_t *out = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, size, size);
        cairo_t *c = cairo_create(out);
        double k = (double)size / cairo_image_surface_get_width(in);
        cairo_scale(c, k, k);
        cairo_set_source_surface(c, in, 0, 0);
        cairo_pattern_set_filter(cairo_get_source(c), CAIRO_FILTER_BEST);
        cairo_paint(c);
        cairo_destroy(c);
        o = copy(out, size, size);
        cairo_surface_destroy(out);
    }
    cairo_surface_destroy(in);
    return o;
}

void ss_image_free(uint8_t *p) { free(p); }
