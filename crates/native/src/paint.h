/* Shapes and text for the app windows. Both systems have their own version. */
#pragma once
#include <stddef.h>
#include <stdint.h>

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
void ss_image_free(uint8_t *p);
