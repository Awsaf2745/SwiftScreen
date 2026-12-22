/* H.264 in both directions through FFmpeg: on the GPU where there is one that
 * can (VA-API for Intel and AMD, NVENC/NVDEC for NVIDIA), else on the CPU. */
#include "native.h"
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_vaapi.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static void say(char *err, size_t n, const char *what, int code) {
    char b[AV_ERROR_MAX_STRING_SIZE] = "";
    if (code < 0) av_strerror(code, b, sizeof b);
    if (err && n) snprintf(err, n, "%s%s%s", what, code < 0 ? ": " : "", b);
}

/* ------------------------------------------------------------ encoding */

struct ss_enc {
    int kind;
    AVCodecContext *c;
    AVFrame *sw, *hw;
    AVPacket *pkt;
    AVBufferRef *dev;
};

void ss_enc_close(ss_enc *e) {
    if (!e) return;
    avcodec_free_context(&e->c);
    av_frame_free(&e->sw);
    av_frame_free(&e->hw);
    av_packet_free(&e->pkt);
    av_buffer_unref(&e->dev);
    av_free(e);
}

static AVCodecContext *enc_context(const AVCodec *codec, int w, int h, int hz, int bitrate) {
    AVCodecContext *c = avcodec_alloc_context3(codec);
    if (!c) return NULL;
    c->width = w;
    c->height = h;
    c->time_base = (AVRational){1, 1000000};
    c->framerate = (AVRational){hz, 1};
    c->sample_aspect_ratio = (AVRational){1, 1};
    c->bit_rate = bitrate;
    c->rc_max_rate = bitrate;
    /* A few frames of slack: sharp bursts without queueing delay. */
    c->rc_buffer_size = (int)((int64_t)bitrate * 4 / (hz > 0 ? hz : 1));
    c->max_b_frames = 0;
    /* Keyframes only on request; periodic ones cause visible hitches. */
    c->gop_size = 100000;
    c->color_range = AVCOL_RANGE_MPEG;
    c->colorspace = AVCOL_SPC_BT709;
    c->color_primaries = AVCOL_PRI_BT709;
    c->color_trc = AVCOL_TRC_BT709;
    c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    return c;
}

static int open_nvenc(ss_enc *e, const AVCodec *codec, int w, int h, int hz, int bitrate) {
    e->c = enc_context(codec, w, h, hz, bitrate);
    if (!e->c) return AVERROR(ENOMEM);
    e->c->pix_fmt = AV_PIX_FMT_NV12;
    AVDictionary *o = NULL;
    av_dict_set(&o, "preset", "p3", 0);
    av_dict_set(&o, "tune", "ull", 0);
    av_dict_set(&o, "profile", "high", 0);
    av_dict_set(&o, "rc", "cbr", 0);
    av_dict_set(&o, "zerolatency", "1", 0);
    av_dict_set(&o, "delay", "0", 0);
    av_dict_set(&o, "forced-idr", "1", 0);
    int r = avcodec_open2(e->c, codec, &o);
    av_dict_free(&o);
    return r;
}

static int open_vaapi(ss_enc *e, const AVCodec *codec, int w, int h, int hz, int bitrate) {
    /* Drivers differ in which rate control and power modes they offer. */
    static const struct { const char *rc, *low; } tries[] = {
        {"CBR", "0"}, {"CBR", "1"}, {"VBR", "0"}, {"VBR", "1"}, {"auto", "0"}, {"auto", "1"},
    };
    int r = AVERROR(ENODEV);
    for (int n = 128; n < 136; n++) {
        char node[32];
        snprintf(node, sizeof node, "/dev/dri/renderD%d", n);
        if (access(node, R_OK | W_OK)) continue;
        av_buffer_unref(&e->dev);
        r = av_hwdevice_ctx_create(&e->dev, AV_HWDEVICE_TYPE_VAAPI, node, NULL, 0);
        if (r < 0) continue;
        AVBufferRef *fr = av_hwframe_ctx_alloc(e->dev);
        if (!fr) return AVERROR(ENOMEM);
        AVHWFramesContext *f = (AVHWFramesContext *)fr->data;
        f->format = AV_PIX_FMT_VAAPI;
        f->sw_format = AV_PIX_FMT_NV12;
        f->width = w;
        f->height = h;
        f->initial_pool_size = 8;
        r = av_hwframe_ctx_init(fr);
        for (size_t i = 0; r >= 0 && i < sizeof tries / sizeof *tries; i++) {
            avcodec_free_context(&e->c);
            e->c = enc_context(codec, w, h, hz, bitrate);
            if (!e->c) { r = AVERROR(ENOMEM); break; }
            e->c->pix_fmt = AV_PIX_FMT_VAAPI;
            e->c->profile = AV_PROFILE_H264_HIGH;
            e->c->hw_frames_ctx = av_buffer_ref(fr);
            AVDictionary *o = NULL;
            av_dict_set(&o, "rc_mode", tries[i].rc, 0);
            av_dict_set(&o, "low_power", tries[i].low, 0);
            av_dict_set(&o, "async_depth", "1", 0);
            int k = avcodec_open2(e->c, codec, &o);
            av_dict_free(&o);
            if (k >= 0) {
                av_buffer_unref(&fr);
                return 0;
            }
            if (i + 1 == sizeof tries / sizeof *tries) r = k;
        }
        av_buffer_unref(&fr);
    }
    return r < 0 ? r : AVERROR(ENODEV);
}

static int open_cpu(ss_enc *e, const AVCodec *codec, int w, int h, int hz, int bitrate) {
    e->c = enc_context(codec, w, h, hz, bitrate);
    if (!e->c) return AVERROR(ENOMEM);
    e->c->pix_fmt = AV_PIX_FMT_YUV420P;
    long cpus = sysconf(_SC_NPROCESSORS_ONLN);
    int t = cpus >= 8 ? 4 : cpus >= 4 ? 3 : cpus >= 2 ? 2 : 1;
    e->c->thread_count = t;
    e->c->slices = t;
    AVDictionary *o = NULL;
    av_dict_set(&o, "rc_mode", "bitrate", 0);
    av_dict_set(&o, "allow_skip_frames", "0", 0);
    int r = avcodec_open2(e->c, codec, &o);
    av_dict_free(&o);
    return r;
}

ss_enc *ss_enc_open(int kind, int w, int h, int hz, int bitrate, char *err, size_t n) {
    static const char *names[] = {"h264_nvenc", "h264_vaapi", "libopenh264"};
    const AVCodec *codec = kind >= 0 && kind < 3 ? avcodec_find_encoder_by_name(names[kind]) : NULL;
    if (!codec) {
        say(err, n, "not in this build", 0);
        return NULL;
    }
    av_log_set_level(AV_LOG_QUIET);
    ss_enc *e = av_mallocz(sizeof *e);
    if (!e) return NULL;
    e->kind = kind;
    int r = kind == 0 ? open_nvenc(e, codec, w, h, hz, bitrate)
          : kind == 1 ? open_vaapi(e, codec, w, h, hz, bitrate)
                      : open_cpu(e, codec, w, h, hz, bitrate);
    if (r >= 0) {
        e->pkt = av_packet_alloc();
        e->sw = av_frame_alloc();
        e->hw = av_frame_alloc();
        if (e->pkt && e->sw && e->hw) {
            e->sw->format = kind == 2 ? AV_PIX_FMT_YUV420P : AV_PIX_FMT_NV12;
            e->sw->width = w;
            e->sw->height = h;
            r = av_frame_get_buffer(e->sw, 0);
        } else {
            r = AVERROR(ENOMEM);
        }
    }
    if (r < 0) {
        say(err, n, names[kind], r);
        ss_enc_close(e);
        return NULL;
    }
    return e;
}

int ss_enc_encode(ss_enc *e, const uint8_t *nv12, int64_t pts, int key, ss_packet_cb cb, void *user) {
    int w = e->sw->width, h = e->sw->height;
    int r = av_frame_make_writable(e->sw); /* the encoder may still hold the last one */
    if (r < 0) return r;
    av_image_copy_plane(e->sw->data[0], e->sw->linesize[0], nv12, w, w, h);
    const uint8_t *uv = nv12 + (size_t)w * h;
    if (e->kind == 2) {
        for (int y = 0; y < h / 2; y++) {
            const uint8_t *s = uv + (size_t)y * w;
            uint8_t *u = e->sw->data[1] + (ptrdiff_t)y * e->sw->linesize[1], *v = e->sw->data[2] + (ptrdiff_t)y * e->sw->linesize[2];
            for (int x = 0; x < w / 2; x++) {
                u[x] = s[2 * x];
                v[x] = s[2 * x + 1];
            }
        }
    } else {
        av_image_copy_plane(e->sw->data[1], e->sw->linesize[1], uv, w, w, h / 2);
    }
    AVFrame *f = e->sw;
    if (e->kind == 1) {
        av_frame_unref(e->hw);
        if ((r = av_hwframe_get_buffer(e->c->hw_frames_ctx, e->hw, 0)) < 0) return r;
        if ((r = av_hwframe_transfer_data(e->hw, e->sw, 0)) < 0) return r;
        f = e->hw;
    }
    f->pts = pts;
    f->pict_type = key ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    f->color_range = AVCOL_RANGE_MPEG;
    f->colorspace = AVCOL_SPC_BT709;
    if ((r = avcodec_send_frame(e->c, f)) < 0) return r;
    for (;;) {
        r = avcodec_receive_packet(e->c, e->pkt);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return 0;
        if (r < 0) return r;
        cb(user, e->pkt->data, (size_t)e->pkt->size, !!(e->pkt->flags & AV_PKT_FLAG_KEY), e->pkt->pts);
        av_packet_unref(e->pkt);
    }
}

int ss_enc_bitrate(ss_enc *e, int bitrate) {
    if (e->kind != 0) return 0;
    /* NVENC notices these between frames and reconfigures itself. */
    e->c->bit_rate = bitrate;
    e->c->rc_max_rate = bitrate;
    e->c->rc_buffer_size = (int)((int64_t)bitrate * 4 / (e->c->framerate.num > 0 ? e->c->framerate.num : 1));
    return 1;
}

/* ------------------------------------------------------------ decoding */

struct ss_dec {
    AVCodecContext *c;
    AVPacket *pkt;
    AVFrame *frame;
    AVBufferRef *dev;
    enum AVPixelFormat want;
    char name[160];
};

static enum AVPixelFormat pick(AVCodecContext *c, const enum AVPixelFormat *list) {
    ss_dec *d = c->opaque;
    for (const enum AVPixelFormat *p = list; *p != AV_PIX_FMT_NONE; p++) {
        if (d->want == AV_PIX_FMT_NONE ? !(av_pix_fmt_desc_get(*p)->flags & AV_PIX_FMT_FLAG_HWACCEL) : *p == d->want) return *p;
    }
    return AV_PIX_FMT_NONE; /* the GPU can't do this stream; the caller tries the next way */
}

void ss_dec_close(ss_dec *d) {
    if (!d) return;
    avcodec_free_context(&d->c);
    av_packet_free(&d->pkt);
    av_frame_free(&d->frame);
    av_buffer_unref(&d->dev);
    av_free(d);
}

static VADisplay display(const ss_dec *d) {
    const AVHWDeviceContext *c = (const AVHWDeviceContext *)d->dev->data;
    return ((const AVVAAPIDeviceContext *)c->hwctx)->display;
}

ss_dec *ss_dec_open(int way, char *err, size_t n) {
    av_log_set_level(AV_LOG_QUIET);
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
    ss_dec *d = av_mallocz(sizeof *d);
    if (!codec || !d) {
        say(err, n, "no H.264 decoder", 0);
        av_free(d);
        return NULL;
    }
    d->want = AV_PIX_FMT_NONE;
    int r = 0;
    if (way < SS_DEC_CUDA) {
        char node[32];
        snprintf(node, sizeof node, "/dev/dri/renderD%d", 128 + way);
        if (access(node, F_OK)) {
            av_free(d);
            return NULL;
        }
        r = access(node, R_OK | W_OK) ? AVERROR(EACCES) : av_hwdevice_ctx_create(&d->dev, AV_HWDEVICE_TYPE_VAAPI, node, NULL, 0);
        d->want = AV_PIX_FMT_VAAPI;
        const char *v = r >= 0 ? vaQueryVendorString(display(d)) : NULL;
        snprintf(d->name, sizeof d->name, "VA-API on renderD%d%s%.110s%s", 128 + way, v ? " (" : "", v ? v : "", v ? ")" : "");
    } else if (way == SS_DEC_CUDA) {
        r = av_hwdevice_ctx_create(&d->dev, AV_HWDEVICE_TYPE_CUDA, NULL, NULL, 0);
        d->want = AV_PIX_FMT_CUDA;
        snprintf(d->name, sizeof d->name, "NVDEC");
    } else {
        snprintf(d->name, sizeof d->name, "CPU");
    }
    if (r >= 0) {
        d->c = avcodec_alloc_context3(codec);
        d->pkt = av_packet_alloc();
        d->frame = av_frame_alloc();
        r = AVERROR(ENOMEM);
    }
    if (d->c && d->pkt && d->frame) {
        d->c->opaque = d;
        d->c->get_format = pick;
        d->c->flags |= AV_CODEC_FLAG_LOW_DELAY;
        d->c->pkt_timebase = (AVRational){1, 1000000};
        if (d->dev) {
            d->c->hw_device_ctx = av_buffer_ref(d->dev);
            /* Room for pictures waiting to be shown. */
            d->c->extra_hw_frames = 8;
            d->c->thread_count = 1;
        } else {
            /* Frame threads would add a frame of delay each. */
            d->c->thread_type = FF_THREAD_SLICE;
            d->c->thread_count = 4;
        }
        r = avcodec_open2(d->c, codec, NULL);
    }
    if (r < 0) {
        say(err, n, d->name, r);
        ss_dec_close(d);
        return NULL;
    }
    return d;
}

const char *ss_dec_name(const ss_dec *d) { return d->name; }

static int drain(ss_dec *d, ss_frame_cb cb, void *user) {
    for (;;) {
        int r = avcodec_receive_frame(d->c, d->frame);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return 0;
        if (r < 0) return r;
        /* VA-API works in the background and tells of trouble only here. Waiting
         * also means that every picture handed on is ready to be drawn. */
        if (d->frame->format == AV_PIX_FMT_VAAPI &&
            vaSyncSurface(display(d), (VASurfaceID)(uintptr_t)d->frame->data[3]) != VA_STATUS_SUCCESS) {
            av_frame_unref(d->frame);
            return AVERROR(EIO);
        }
        AVFrame *f = av_frame_alloc();
        if (!f) return AVERROR(ENOMEM);
        av_frame_move_ref(f, d->frame);
        cb(user, f);
    }
}

int ss_dec_decode(ss_dec *d, const uint8_t *data, size_t len, int64_t pts, ss_frame_cb cb, void *user) {
    /* Copied, because the parser reads a little past the end. */
    int r = av_new_packet(d->pkt, (int)len);
    if (r < 0) return r;
    memcpy(d->pkt->data, data, len);
    d->pkt->pts = d->pkt->dts = pts;
    r = avcodec_send_packet(d->c, d->pkt);
    if (r == AVERROR(EAGAIN)) {
        if ((r = drain(d, cb, user)) >= 0) r = avcodec_send_packet(d->c, d->pkt);
    }
    av_packet_unref(d->pkt);
    return r < 0 ? r : drain(d, cb, user);
}

void ss_frame_info(const ss_frame *f, int *w, int *h, int64_t *pts) {
    *w = f->width;
    *h = f->height;
    *pts = f->pts != AV_NOPTS_VALUE ? f->pts : f->best_effort_timestamp;
}

void ss_frame_free(ss_frame *f) { av_frame_free(&f); }

ss_frame *ss_frame_make(const uint8_t *nv12, int w, int h, int64_t pts) {
    AVFrame *f = av_frame_alloc();
    if (!f) return NULL;
    f->format = AV_PIX_FMT_NV12;
    f->width = w;
    f->height = h;
    f->pts = pts;
    if (av_frame_get_buffer(f, 0) < 0) {
        av_frame_free(&f);
        return NULL;
    }
    av_image_copy_plane(f->data[0], f->linesize[0], nv12, w, w, h);
    av_image_copy_plane(f->data[1], f->linesize[1], nv12 + (size_t)w * (size_t)h, w, w, h / 2);
    return f;
}

int ss_frame_nv12(const ss_frame *f, uint8_t *out, size_t len) {
    size_t w = (size_t)f->width, h = (size_t)f->height;
    if (len < w * h * 3 / 2) return -1;
    AVFrame *t = NULL;
    const AVFrame *s = f;
    if (f->hw_frames_ctx) {
        t = av_frame_alloc();
        if (!t || av_hwframe_transfer_data(t, f, 0) < 0) {
            av_frame_free(&t);
            return -1;
        }
        s = t;
    }
    for (size_t y = 0; y < h; y++) memcpy(out + y * w, s->data[0] + (ptrdiff_t)y * s->linesize[0], w);
    uint8_t *uv = out + w * h;
    for (size_t y = 0; y < h / 2; y++) {
        if (s->format == AV_PIX_FMT_NV12) {
            memcpy(uv + y * w, s->data[1] + (ptrdiff_t)y * s->linesize[1], w);
        } else {
            for (size_t x = 0; x < w / 2; x++) {
                uv[y * w + 2 * x] = s->data[1][(ptrdiff_t)y * s->linesize[1] + (ptrdiff_t)x];
                uv[y * w + 2 * x + 1] = s->data[2][(ptrdiff_t)y * s->linesize[2] + (ptrdiff_t)x];
            }
        }
    }
    av_frame_free(&t);
    return 0;
}

/* ------------------------------------------------------------ colour */

/* The same BT.709 limited-range conversion that GPUs do on the Windows side.
 * One clone per instruction set; the loader picks the best for this CPU. */
__attribute__((target_clones("avx2", "default")))
void ss_bgrx_to_nv12(const uint8_t *src, int stride, uint8_t *y, uint8_t *uv, int pitch, int w, int h) {
    for (int j = 0; j < h; j++) {
        const uint8_t *restrict s = src + (ptrdiff_t)j * stride;
        uint8_t *restrict d = y + (ptrdiff_t)j * pitch;
        for (int i = 0; i < w; i++) {
            int b = s[4 * i], g = s[4 * i + 1], r = s[4 * i + 2];
            d[i] = (uint8_t)((11966 * r + 40254 * g + 4064 * b + (16 << 16) + 32768) >> 16);
        }
    }
    for (int j = 0; j + 1 < h; j += 2) {
        const uint8_t *restrict s = src + (ptrdiff_t)j * stride;
        const uint8_t *restrict t = s + stride;
        uint8_t *restrict d = uv + (ptrdiff_t)(j / 2) * pitch;
        for (int i = 0; i < w / 2; i++) {
            int b = s[8 * i] + s[8 * i + 4] + t[8 * i] + t[8 * i + 4];
            int g = s[8 * i + 1] + s[8 * i + 5] + t[8 * i + 1] + t[8 * i + 5];
            int r = s[8 * i + 2] + s[8 * i + 6] + t[8 * i + 2] + t[8 * i + 6];
            d[2 * i] = (uint8_t)((-6596 * r - 22189 * g + 28784 * b + (128 << 18) + 131072) >> 18);
            d[2 * i + 1] = (uint8_t)((28784 * r - 26145 * g - 2639 * b + (128 << 18) + 131072) >> 18);
        }
    }
}
