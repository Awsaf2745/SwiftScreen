/* The app windows' shapes and text, with Core Graphics and Core Text. Used on
 * the main thread and, for the viewer's labels, on the one that draws. */
#import <AppKit/AppKit.h>
#import <CoreText/CoreText.h>
#include "mac.h"

struct ss_paint {
    CGContextRef c;
};

static CGContextRef bitmap(int w, int h, CGImageAlphaInfo alpha) {
    CGColorSpaceRef s = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef c = CGBitmapContextCreate(NULL, (size_t)w, (size_t)h, 8, 0, s, (CGBitmapInfo)alpha | kCGBitmapByteOrder32Little);
    CGColorSpaceRelease(s);
    return c;
}

ss_paint *ss_paint_new(int w, int h, double scale) {
    ss_paint *p = calloc(1, sizeof *p);
    if (!p) return NULL;
    p->c = bitmap(w, h, kCGImageAlphaNoneSkipFirst);
    if (!p->c) {
        free(p);
        return NULL;
    }
    // Points from the top left corner, like everywhere else in the app.
    CGContextTranslateCTM(p->c, 0, h);
    CGContextScaleCTM(p->c, scale, -scale);
    return p;
}

void ss_paint_free(ss_paint *p) {
    if (!p) return;
    CGContextRelease(p->c);
    free(p);
}

static CGColorRef colour(uint32_t rgb) {
    return CGColorCreateSRGB((rgb >> 16 & 255) / 255.0, (rgb >> 8 & 255) / 255.0, (rgb & 255) / 255.0, 1);
}

static void ink(CGContextRef c, uint32_t rgb) {
    CGColorRef k = colour(rgb);
    CGContextSetFillColorWithColor(c, k);
    CGContextSetStrokeColorWithColor(c, k);
    CGColorRelease(k);
}

void ss_paint_clear(ss_paint *p, uint32_t rgb) {
    ink(p->c, rgb);
    CGContextFillRect(p->c, CGContextGetClipBoundingBox(p->c));
}

static void rounded(CGContextRef c, double x, double y, double w, double h, double r) {
    r = fmax(0, fmin(r, fmin(w, h) / 2));
    CGPathRef path = CGPathCreateWithRoundedRect(CGRectMake(x, y, w, h), r, r, NULL);
    CGContextBeginPath(c);
    CGContextAddPath(c, path);
    CGPathRelease(path);
}

void ss_paint_fill(ss_paint *p, double x, double y, double w, double h, double r, uint32_t rgb) {
    ink(p->c, rgb);
    rounded(p->c, x, y, w, h, r);
    CGContextFillPath(p->c);
}

void ss_paint_stroke(ss_paint *p, double x, double y, double w, double h, double r, uint32_t rgb, double line) {
    ink(p->c, rgb);
    CGContextSetLineWidth(p->c, line);
    rounded(p->c, x + 0.5, y + 0.5, w - 1, h - 1, r);
    CGContextStrokePath(p->c);
}

/* Breaks the text into lines that fit `wrap`, if that isn't 0. */
static CTFramesetterRef layout(const char *s, int len, double wrap, double size, int bold, uint32_t rgb, double *w, double *h) {
    NSString *t = [[NSString alloc] initWithBytes:s length:(NSUInteger)len encoding:NSUTF8StringEncoding] ?: @"";
    NSFont *font = [NSFont systemFontOfSize:size weight:bold ? NSFontWeightSemibold : NSFontWeightRegular];
    CGColorRef k = colour(rgb);
    NSDictionary *look = @{(__bridge id)kCTFontAttributeName : font, (__bridge id)kCTForegroundColorAttributeName : (__bridge id)k};
    NSAttributedString *a = [[NSAttributedString alloc] initWithString:t attributes:look];
    CGColorRelease(k);
    CTFramesetterRef f = CTFramesetterCreateWithAttributedString((__bridge CFAttributedStringRef)a);
    CGSize room = CGSizeMake(wrap > 0 ? wrap : 1e5, 1e5);
    CGSize z = CTFramesetterSuggestFrameSizeWithConstraints(f, CFRangeMake(0, 0), NULL, room, NULL);
    *w = ceil(z.width);
    *h = ceil(z.height);
    return f;
}

/* In a context whose y runs downwards. */
static void put(CGContextRef c, CTFramesetterRef f, double x, double y, double w, double h) {
    h += 2; // rounding must not cost the last line
    CGPathRef path = CGPathCreateWithRect(CGRectMake(0, 0, w, h), NULL);
    CTFrameRef lines = CTFramesetterCreateFrame(f, CFRangeMake(0, 0), path, NULL);
    CGPathRelease(path);
    CGContextSaveGState(c);
    CGContextTranslateCTM(c, x, y + h);
    CGContextScaleCTM(c, 1, -1);
    CGContextSetTextMatrix(c, CGAffineTransformIdentity);
    CTFrameDraw(lines, c);
    CGContextRestoreGState(c);
    CFRelease(lines);
}

void ss_paint_text(ss_paint *p, const char *s, int len, double x, double y, double wrap, double size, int bold, uint32_t rgb, int draw,
                   double *w, double *h) {
    @autoreleasepool {
        CTFramesetterRef f = layout(s, len, wrap, size, bold, rgb, w, h);
        if (draw) put(p->c, f, x, y, wrap > 0 ? wrap : *w + 1, *h);
        CFRelease(f);
    }
}

const uint8_t *ss_paint_data(ss_paint *p, int *stride) {
    CGContextFlush(p->c);
    *stride = (int)CGBitmapContextGetBytesPerRow(p->c);
    return CGBitmapContextGetData(p->c);
}

CGImageRef sm_paint_image(ss_paint *p) { return CGBitmapContextCreateImage(p->c); }

uint8_t *ss_text_image(const char *s, int len, double px, int max_w, int *w, int *h) {
    @autoreleasepool {
        int pad = (int)(px * 0.7);
        double tw, th;
        CTFramesetterRef f = layout(s, len, 0, px, 0, 0xffffff, &tw, &th);
        if (max_w > 2 * pad + 40 && tw + 2 * pad > max_w) {
            CFRelease(f);
            f = layout(s, len, max_w - 2 * pad, px, 0, 0xffffff, &tw, &th);
        }
        *w = (int)tw + 2 * pad;
        *h = (int)th + pad;
        uint8_t *out = NULL;
        CGContextRef c = bitmap(*w, *h, kCGImageAlphaPremultipliedFirst);
        if (c) {
            CGContextSetRGBFillColor(c, 0, 0, 0, 0.72);
            CGContextFillRect(c, CGRectMake(0, 0, *w, *h));
            CGContextTranslateCTM(c, 0, *h);
            CGContextScaleCTM(c, 1, -1);
            put(c, f, pad, pad / 2, tw + 1, th);
            CGContextFlush(c);
            const uint8_t *d = CGBitmapContextGetData(c);
            size_t stride = CGBitmapContextGetBytesPerRow(c), row = (size_t)*w * 4;
            out = malloc(row * (size_t)*h);
            for (int y = 0; out && y < *h; y++) memcpy(out + (size_t)y * row, d + (size_t)y * stride, row);
            CGContextRelease(c);
        }
        CFRelease(f);
        return out;
    }
}

void ss_image_free(uint8_t *p) { free(p); }
