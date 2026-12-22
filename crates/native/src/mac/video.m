/* H.264 with VideoToolbox, and the pictures that go in and come out. */
#import <CoreMedia/CoreMedia.h>
#import <VideoToolbox/VideoToolbox.h>
#include "mac.h"

/* ---- pictures ---- */

static NSDictionary *pictures(void) {
    return @{
        (__bridge id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
        (__bridge id)kCVPixelBufferMetalCompatibilityKey : @YES,
        (__bridge id)kCVPixelBufferIOSurfacePropertiesKey : @{},
    };
}

void sm_frame_size(sm_frame *f, int *w, int *h) {
    *w = (int)CVPixelBufferGetWidth(f);
    *h = (int)CVPixelBufferGetHeight(f);
}

/* Copies the rows of both planes, out of the picture or into it. */
static int copy(sm_frame *f, uint8_t *nv12, size_t len, bool out) {
    size_t w = CVPixelBufferGetWidth(f), h = CVPixelBufferGetHeight(f);
    CVPixelBufferLockFlags how = out ? kCVPixelBufferLock_ReadOnly : 0;
    if (len < w * h * 3 / 2 || CVPixelBufferGetPlaneCount(f) != 2 || CVPixelBufferLockBaseAddress(f, how) != kCVReturnSuccess) return 0;
    for (size_t i = 0; i < 2; i++) {
        uint8_t *p = CVPixelBufferGetBaseAddressOfPlane(f, i);
        size_t stride = CVPixelBufferGetBytesPerRowOfPlane(f, i);
        for (size_t y = 0; y < (i ? h / 2 : h); y++, nv12 += w) {
            if (out) memcpy(nv12, p + y * stride, w);
            else memcpy(p + y * stride, nv12, w);
        }
    }
    CVPixelBufferUnlockBaseAddress(f, how);
    return 1;
}

int sm_frame_nv12(sm_frame *f, uint8_t *out, size_t len) { return copy(f, out, len, true); }

sm_frame *sm_frame_make(const uint8_t *nv12, int w, int h) {
    @autoreleasepool {
        CVPixelBufferRef f = NULL;
        CFDictionaryRef a = (__bridge CFDictionaryRef)pictures();
        CVPixelBufferCreate(NULL, (size_t)w, (size_t)h, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, a, &f);
        if (f && !copy(f, (uint8_t *)nv12, (size_t)w * (size_t)h * 3 / 2, false)) {
            CVPixelBufferRelease(f);
            f = NULL;
        }
        return f;
    }
}

void sm_frame_free(sm_frame *f) { CVPixelBufferRelease(f); }

/* ---- decoding ---- */

struct sm_dec {
    VTDecompressionSessionRef session;
    CMVideoFormatDescriptionRef format;
    CVPixelBufferRef got;
    OSStatus status;
};

static void decoded(void *user, void *frame, OSStatus status, VTDecodeInfoFlags flags, CVImageBufferRef image, CMTime pts, CMTime duration) {
    sm_dec *d = user;
    d->status = status;
    if (status == noErr && image) {
        CVPixelBufferRelease(d->got);
        d->got = CVPixelBufferRetain(image);
    }
}

void sm_dec_close(sm_dec *d) {
    if (!d) return;
    if (d->session) {
        VTDecompressionSessionInvalidate(d->session);
        CFRelease(d->session);
    }
    if (d->format) CFRelease(d->format);
    CVPixelBufferRelease(d->got);
    free(d);
}

sm_dec *sm_dec_open(const uint8_t *const *sets, const size_t *sizes, size_t count, int hardware, char *err, size_t errlen) {
    @autoreleasepool {
        sm_dec *d = calloc(1, sizeof *d);
        if (!d) return NULL;
        OSStatus s = CMVideoFormatDescriptionCreateFromH264ParameterSets(NULL, count, sets, sizes, 4, &d->format);
        if (s == noErr) {
            NSDictionary *how = @{(__bridge id)kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder : @(hardware != 0)};
            VTDecompressionOutputCallbackRecord cb = {decoded, d};
            s = VTDecompressionSessionCreate(NULL, d->format, (__bridge CFDictionaryRef)how, (__bridge CFDictionaryRef)pictures(), &cb, &d->session);
        }
        if (s != noErr) {
            sm_say(err, errlen, d->format ? @"no decoder for this video" : @"the video's description can't be read", s);
            sm_dec_close(d);
            return NULL;
        }
        VTSessionSetProperty(d->session, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue);
        return d;
    }
}

int sm_dec_hardware(sm_dec *d) {
    CFBooleanRef v = NULL;
    VTSessionCopyProperty(d->session, kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder, NULL, &v);
    int yes = v == kCFBooleanTrue;
    if (v) CFRelease(v);
    return yes;
}

int sm_dec_decode(sm_dec *d, const uint8_t *data, size_t len, sm_frame **out) {
    @autoreleasepool {
        *out = NULL;
        CMBlockBufferRef block = NULL;
        CMSampleBufferRef sample = NULL;
        // Borrows the data: everything is done with it when this returns.
        OSStatus s = CMBlockBufferCreateWithMemoryBlock(NULL, (void *)data, len, kCFAllocatorNull, NULL, 0, len, 0, &block);
        if (s == noErr) s = CMSampleBufferCreateReady(NULL, block, d->format, 1, 0, NULL, 1, &len, &sample);
        if (s == noErr) {
            d->status = noErr;
            s = VTDecompressionSessionDecodeFrame(d->session, sample, 0, NULL, NULL);
            VTDecompressionSessionWaitForAsynchronousFrames(d->session);
            if (s == noErr) s = d->status;
        }
        if (sample) CFRelease(sample);
        if (block) CFRelease(block);
        *out = d->got;
        d->got = NULL;
        return (int)s;
    }
}

/* ---- encoding ---- */

struct sm_enc {
    VTCompressionSessionRef session;
    sm_packet_cb cb;
    void *user;
    bool steady; /* never sends bursts */
};

/* The parameter sets and then the frame, each part after its length. */
static uint8_t *gather(CMSampleBufferRef sample, bool key, size_t *len) {
    CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
    CMBlockBufferRef data = CMSampleBufferGetDataBuffer(sample);
    size_t sets = 0, total = data ? CMBlockBufferGetDataLength(data) : 0;
    int prefix = 0;
    if (!total || CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, 0, NULL, NULL, &sets, &prefix) != noErr || prefix != 4) return NULL;
    if (!key) sets = 0;
    const uint8_t *p;
    size_t n;
    size_t all = total;
    for (size_t i = 0; i < sets; i++) {
        if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, i, &p, &n, NULL, NULL) != noErr) return NULL;
        all += 4 + n;
    }
    uint8_t *out = malloc(all), *to = out;
    if (!out) return NULL;
    for (size_t i = 0; i < sets; i++) {
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, i, &p, &n, NULL, NULL);
        uint32_t size = CFSwapInt32HostToBig((uint32_t)n);
        memcpy(to, &size, 4);
        memcpy(to + 4, p, n);
        to += 4 + n;
    }
    if (CMBlockBufferCopyDataBytes(data, 0, total, to) != noErr) {
        free(out);
        return NULL;
    }
    *len = all;
    return out;
}

static void encoded(void *user, void *frame, OSStatus status, VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
    @autoreleasepool {
        sm_enc *e = user;
        size_t len = 0;
        bool key = false;
        uint8_t *data = NULL;
        if (status == noErr && sample && !(flags & kVTEncodeInfo_FrameDropped)) {
            NSArray<NSDictionary *> *about = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, false);
            key = ![about.firstObject[(__bridge id)kCMSampleAttachmentKey_NotSync] boolValue];
            data = gather(sample, key, &len);
        }
        e->cb(e->user, data, len, key, (uint64_t)(uintptr_t)frame);
        free(data);
    }
}

static OSStatus set(sm_enc *e, CFStringRef key, id value) { return VTSessionSetProperty(e->session, key, (__bridge CFTypeRef)value); }

int sm_enc_bitrate(sm_enc *e, int bitrate) {
    @autoreleasepool {
        OSStatus s = set(e, kVTCompressionPropertyKey_AverageBitRate, @(bitrate));
        // Bytes per tenth of a second, so that no single frame becomes a burst.
        // The encoder made for low delay sees to that itself.
        if (!e->steady) set(e, kVTCompressionPropertyKey_DataRateLimits, @[ @(bitrate / 8.0 / 10 * 1.5), @0.1 ]);
        return s == noErr;
    }
}

void sm_enc_close(sm_enc *e) {
    if (!e) return;
    if (e->session) {
        VTCompressionSessionCompleteFrames(e->session, kCMTimeInvalid);
        VTCompressionSessionInvalidate(e->session);
        CFRelease(e->session);
    }
    free(e);
}

sm_enc *sm_enc_open(int kind, int w, int h, int hz, int bitrate, sm_packet_cb cb, void *user, char *err, size_t errlen) {
    @autoreleasepool {
        sm_enc *e = calloc(1, sizeof *e);
        if (!e) return NULL;
        e->cb = cb;
        e->user = user;
        e->steady = kind == 0;
        NSDictionary *how = kind == 0 ? @{(__bridge id)kVTVideoEncoderSpecification_EnableLowLatencyRateControl : @YES}
                                      : @{(__bridge id)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder : @(kind == 1)};
        OSStatus s = VTCompressionSessionCreate(NULL, w, h, kCMVideoCodecType_H264, (__bridge CFDictionaryRef)how, NULL, NULL, encoded, e, &e->session);
        if (s != noErr) {
            sm_say(err, errlen, @"no such encoder", s);
            sm_enc_close(e);
            return NULL;
        }
        set(e, kVTCompressionPropertyKey_RealTime, @YES);
        set(e, kVTCompressionPropertyKey_AllowFrameReordering, @NO);
        s = set(e, kVTCompressionPropertyKey_ProfileLevel, (__bridge id)kVTProfileLevel_H264_ConstrainedHigh_AutoLevel);
        if (s != noErr) set(e, kVTCompressionPropertyKey_ProfileLevel, (__bridge id)kVTProfileLevel_H264_High_AutoLevel);
        // Keyframes come when the client asks for one.
        set(e, kVTCompressionPropertyKey_MaxKeyFrameInterval, @(INT32_MAX));
        set(e, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, @(1e6));
        set(e, kVTCompressionPropertyKey_ExpectedFrameRate, @(hz));
        set(e, kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, @YES);
        if (!sm_enc_bitrate(e, bitrate)) {
            sm_say(err, errlen, @"the encoder can't be told how much to send", 0);
            sm_enc_close(e);
            return NULL;
        }
        s = VTCompressionSessionPrepareToEncodeFrames(e->session);
        if (s != noErr) {
            sm_say(err, errlen, @"the encoder doesn't start", s);
            sm_enc_close(e);
            return NULL;
        }
        return e;
    }
}

int sm_enc_encode(sm_enc *e, sm_frame *f, uint64_t pts, int key) {
    @autoreleasepool {
        CMTime at = CMTimeMake((int64_t)pts, 1000000);
        NSDictionary *want = key ? @{(__bridge id)kVTEncodeFrameOptionKey_ForceKeyFrame : @YES} : nil;
        return (int)VTCompressionSessionEncodeFrame(e->session, f, at, kCMTimeInvalid, (__bridge CFDictionaryRef)want, (void *)(uintptr_t)pts, NULL);
    }
}

void sm_enc_flush(sm_enc *e) { VTCompressionSessionCompleteFrames(e->session, kCMTimeInvalid); }
