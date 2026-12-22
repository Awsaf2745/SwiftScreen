/* The flat interface between SwiftScreen's Rust code and the C libraries. */
#pragma once
#include <stddef.h>
#include <stdint.h>

/* ---- media.c ---- */
typedef struct ss_enc ss_enc;
typedef struct ss_dec ss_dec;
typedef struct AVFrame ss_frame;
typedef void (*ss_packet_cb)(void *user, const uint8_t *data, size_t len, int key, int64_t pts);
typedef void (*ss_frame_cb)(void *user, ss_frame *frame);

/* kind: 0 NVENC, 1 VA-API, 2 OpenH264 on the CPU */
ss_enc *ss_enc_open(int kind, int w, int h, int hz, int bitrate, char *err, size_t errlen);
int ss_enc_encode(ss_enc *e, const uint8_t *nv12, int64_t pts, int key, ss_packet_cb cb, void *user);
/* 1 if applied, 0 if the encoder has to be reopened for it */
int ss_enc_bitrate(ss_enc *e, int bitrate);
void ss_enc_close(ss_enc *e);

/* Ways to decode, best first: VA-API on the graphics cards renderD128 to
 * renderD135, NVIDIA's own decoder, and the CPU. The error text stays empty for
 * a card that isn't there. */
enum { SS_DEC_CUDA = 8, SS_DEC_CPU = 9 };
ss_dec *ss_dec_open(int way, char *err, size_t errlen);
const char *ss_dec_name(const ss_dec *d);
int ss_dec_decode(ss_dec *d, const uint8_t *data, size_t len, int64_t pts, ss_frame_cb cb, void *user);
void ss_dec_close(ss_dec *d);

void ss_frame_info(const ss_frame *f, int *w, int *h, int64_t *pts);
/* Copies the picture out as NV12. */
int ss_frame_nv12(const ss_frame *f, uint8_t *out, size_t len);
/* A picture that no decoder made; for tests. */
ss_frame *ss_frame_make(const uint8_t *nv12, int w, int h, int64_t pts);
void ss_frame_free(ss_frame *f);

/* BGRX to NV12, BT.709 limited range, for an even-aligned part of the picture. */
void ss_bgrx_to_nv12(const uint8_t *src, int stride, uint8_t *y, uint8_t *uv, int pitch, int w, int h);

/* ---- render.c ---- */
typedef struct ss_gl ss_gl;
ss_gl *ss_gl_open(uint32_t window, char *err, size_t errlen);
void ss_gl_begin(ss_gl *g, int w, int h, uint32_t rgb);
/* Draws the picture into the rectangle. Pass the same frame again to repeat it. */
int ss_gl_picture(ss_gl *g, const ss_frame *f, int x, int y, int w, int h);
/* Small premultiplied BGRA images: the cursor and lines of text. */
void ss_gl_image(ss_gl *g, int slot, int w, int h, const uint8_t *bgra);
void ss_gl_draw(ss_gl *g, int slot, float x, float y, float w, float h);
int ss_gl_present(ss_gl *g);
int ss_gl_read(ss_gl *g, int x, int y, uint8_t *rgba);
const char *ss_gl_path(const ss_gl *g);
/* The graphics card and driver that draw. */
const char *ss_gl_about(const ss_gl *g);
/* For tests: 1 if showing the wrong picture instead of the right one would be
 * noticed, 0 if they look alike. */
int ss_gl_mistrust(ss_gl *g, const ss_frame *right, const ss_frame *shown);
void ss_gl_close(ss_gl *g);

/* ---- paint.c ---- */
typedef struct ss_paint ss_paint;
ss_paint *ss_paint_new(int w, int h, double scale);
void ss_paint_clear(ss_paint *p, uint32_t rgb);
void ss_paint_fill(ss_paint *p, double x, double y, double w, double h, double radius, uint32_t rgb);
void ss_paint_stroke(ss_paint *p, double x, double y, double w, double h, double radius, uint32_t rgb, double line);
void ss_paint_text(ss_paint *p, const char *s, int len, double x, double y, double wrap, double size, int bold, uint32_t rgb, int draw,
                   double *w, double *h);
const uint8_t *ss_paint_data(ss_paint *p, int *stride);
void ss_paint_free(ss_paint *p);
/* A line of white text on a dark plate. Free the result with ss_image_free. */
uint8_t *ss_text_image(const char *s, int len, double px, int max_w, int *w, int *h);
/* A PNG scaled to size x size, premultiplied BGRA. */
uint8_t *ss_icon(const uint8_t *png, size_t len, int size);
void ss_image_free(uint8_t *p);
