/* The displays, an extra one that isn't really there, copying one, and the
 * cursor. */
#import <CoreMedia/CoreMedia.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <dlfcn.h>
#import <pthread.h>
#import <unistd.h>
#include "mac.h"

enum { VENDOR = 0x5353, PRODUCT = 0x0001 }; /* how we recognise our own */

static bool is_ours(CGDirectDisplayID id) {
    return CGDisplayVendorNumber(id) == VENDOR && CGDisplayModelNumber(id) == PRODUCT;
}

int sm_screens(sm_screen *out, int max) {
    @autoreleasepool {
        CGDirectDisplayID ids[32];
        uint32_t n = 0;
        int found = 0;
        if (CGGetActiveDisplayList(32, ids, &n) != kCGErrorSuccess) return 0;
        for (uint32_t i = 0; i < n && found < max; i++) {
            CGDisplayModeRef m = CGDisplayCopyDisplayMode(ids[i]);
            if (!m) continue;
            CGRect r = CGDisplayBounds(ids[i]);
            int w = (int)CGDisplayModeGetPixelWidth(m), h = (int)CGDisplayModeGetPixelHeight(m);
            bool turned = (r.size.width > r.size.height) != (w > h) && w != h;
            out[found++] = (sm_screen){
                .id = ids[i],
                .px = turned ? h : w,
                .py = turned ? w : h,
                .primary = CGDisplayIsMain(ids[i]) != 0,
                .ours = is_ours(ids[i]),
                .x = r.origin.x,
                .y = r.origin.y,
                .w = r.size.width,
                .h = r.size.height,
                .hz = CGDisplayModeGetRefreshRate(m),
            };
            CGDisplayModeRelease(m);
        }
        return found;
    }
}

/* ---- the extra display ---- */

/* Core Graphics has these classes since macOS 11, but no header shows them. We
 * look them up by name, so that the app still starts should they ever go. */
@interface CGVirtualDisplayDescriptor : NSObject
@property(nonatomic) unsigned int vendorID, productID, serialNum, serialNumber, maxPixelsWide, maxPixelsHigh;
@property(strong, nonatomic) NSString *name;
@property(nonatomic) CGSize sizeInMillimeters;
@property(nonatomic) CGPoint redPrimary, greenPrimary, bluePrimary, whitePoint;
@property(strong, nonatomic) id queue;
@property(copy, nonatomic) id terminationHandler;
@end
@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned int)w height:(unsigned int)h refreshRate:(double)hz;
@end
@interface CGVirtualDisplaySettings : NSObject
@property(strong, nonatomic) NSArray *modes;
@property(nonatomic) unsigned int hiDPI, rotation;
@end
@interface CGVirtualDisplay : NSObject
@property(readonly, nonatomic) unsigned int displayID;
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)d;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)s;
@end

static bool same_mode(CGDisplayModeRef a, CGDisplayModeRef b) {
    return CGDisplayModeGetWidth(a) == CGDisplayModeGetWidth(b) && CGDisplayModeGetHeight(a) == CGDisplayModeGetHeight(b) &&
           CGDisplayModeGetPixelWidth(a) == CGDisplayModeGetPixelWidth(b) &&
           CGDisplayModeGetPixelHeight(a) == CGDisplayModeGetPixelHeight(b) &&
           fabs(CGDisplayModeGetRefreshRate(a) - CGDisplayModeGetRefreshRate(b)) < 0.5;
}

static bool has_size(CGDirectDisplayID id, int w, int h) {
    CGDisplayModeRef m = CGDisplayCopyDisplayMode(id);
    bool yes = m && (int)CGDisplayModeGetPixelWidth(m) == w && (int)CGDisplayModeGetPixelHeight(m) == h;
    if (m) CGDisplayModeRelease(m);
    return yes;
}

/* Switches to the mode with that many pixels, dense or not, and the nearest
 * rate. False if there was nothing to do. */
static bool choose(CGDirectDisplayID id, int w, int h, int hz, bool dense) {
    NSDictionary *all = @{(__bridge NSString *)kCGDisplayShowDuplicateLowResolutionModes : @YES};
    NSArray *modes = CFBridgingRelease(CGDisplayCopyAllDisplayModes(id, (__bridge CFDictionaryRef)all));
    CGDisplayModeRef best = NULL;
    double off = 1e9;
    for (NSObject *o in modes) {
        CGDisplayModeRef m = (__bridge CGDisplayModeRef)o;
        if ((int)CGDisplayModeGetPixelWidth(m) != w || (int)CGDisplayModeGetPixelHeight(m) != h) continue;
        bool is_dense = CGDisplayModeGetWidth(m) < CGDisplayModeGetPixelWidth(m);
        double d = fabs(CGDisplayModeGetRefreshRate(m) - hz) + (is_dense != dense ? 1000 : 0);
        if (d < off) {
            off = d;
            best = m;
        }
    }
    CGDisplayModeRef is = CGDisplayCopyDisplayMode(id);
    bool done = !best || (is && same_mode(is, best));
    if (is) CGDisplayModeRelease(is);
    return !done && CGDisplaySetDisplayMode(id, best, NULL) == kCGErrorSuccess;
}

/* The other active displays with their modes. */
static NSArray<NSArray *> *modes_now(void) {
    NSMutableArray *all = [NSMutableArray new];
    CGDirectDisplayID ids[32];
    uint32_t n = 0;
    if (CGGetActiveDisplayList(32, ids, &n) != kCGErrorSuccess) return all;
    for (uint32_t i = 0; i < n; i++) {
        CGDisplayModeRef m = is_ours(ids[i]) ? NULL : CGDisplayCopyDisplayMode(ids[i]);
        if (m) [all addObject:@[ @(ids[i]), CFBridgingRelease(m) ]];
    }
    return all;
}

/* macOS keeps the resolutions for each set of displays, so another one may
 * change those that were there. They should stay as they were. False if there
 * was nothing to do. */
static bool put_back(NSArray<NSArray *> *before) {
    CGDisplayConfigRef c = NULL;
    for (NSArray *d in before) {
        CGDirectDisplayID id = [d[0] unsignedIntValue];
        CGDisplayModeRef was = (__bridge CGDisplayModeRef)d[1], is = CGDisplayCopyDisplayMode(id);
        if (!is) continue;
        bool same = same_mode(was, is);
        CGDisplayModeRelease(is);
        if (same || (!c && CGBeginDisplayConfiguration(&c) != kCGErrorSuccess)) continue;
        CGConfigureDisplayWithDisplayMode(c, id, was, NULL);
    }
    // For good, so that macOS gets it right by itself the next time.
    return c && CGCompleteDisplayConfiguration(c, kCGConfigurePermanently) == kCGErrorSuccess;
}

void *sm_extra_open(int w, int h, int hz, uint32_t *id, char *err, size_t errlen) {
    @autoreleasepool {
        Class D = NSClassFromString(@"CGVirtualDisplayDescriptor"), V = NSClassFromString(@"CGVirtualDisplay");
        Class S = NSClassFromString(@"CGVirtualDisplaySettings"), M = NSClassFromString(@"CGVirtualDisplayMode");
        if (!D || !V || !S || !M) {
            sm_say(err, errlen, @"This version of macOS can't add a display.", 0);
            return NULL;
        }
        bool dense = (w > h ? w : h) >= 2880; // like Apple's own, two pixels to a point
        double ppi = dense ? 220 : 110;
        // One identity per size: macOS remembers where the user puts each.
        unsigned int serial = (unsigned int)w << 16 | (unsigned int)h;
        CGVirtualDisplayDescriptor *d = [[D alloc] init];
        d.queue = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
        d.name = @"SwiftScreen";
        d.whitePoint = CGPointMake(0.3125, 0.3291);
        d.redPrimary = CGPointMake(0.6797, 0.3203);
        d.greenPrimary = CGPointMake(0.2559, 0.6983);
        d.bluePrimary = CGPointMake(0.1494, 0.0557);
        d.maxPixelsWide = (unsigned int)w;
        d.maxPixelsHigh = (unsigned int)h;
        d.sizeInMillimeters = CGSizeMake(25.4 * w / ppi, 25.4 * h / ppi);
        d.vendorID = VENDOR;
        d.productID = PRODUCT;
        // Which of these there is depends on the version.
        if ([d respondsToSelector:@selector(setSerialNum:)]) d.serialNum = serial;
        if ([d respondsToSelector:@selector(setSerialNumber:)]) d.serialNumber = serial;
        NSArray *before = modes_now();
        CGVirtualDisplay *v = [[V alloc] initWithDescriptor:d];
        CGVirtualDisplaySettings *s = [[S alloc] init];
        s.hiDPI = dense;
        unsigned int mw = (unsigned int)(dense ? w / 2 : w), mh = (unsigned int)(dense ? h / 2 : h);
        CGVirtualDisplayMode *fast = [[M alloc] initWithWidth:mw height:mh refreshRate:hz];
        CGVirtualDisplayMode *plain = [[M alloc] initWithWidth:mw height:mh refreshRate:60];
        s.modes = hz == 60 ? @[ plain ] : @[ fast, plain ];
        bool made = v && [v applySettings:s];
        if (v && !made && hz != 60) { // perhaps it's only the rate that it refuses
            s.modes = @[ plain ];
            made = [v applySettings:s];
        }
        if (!made) {
            sm_say(err, errlen, @"macOS refused to add a display.", 0);
            return NULL;
        }
        *id = v.displayID;
        // One change sets off others, some of them a little later, so this is
        // only done once everything has stayed as it should for a while. If it
        // won't have the size after two seconds, it may keep what it has.
        for (int i = 0, tries = 0, calm = 0; i < 100 && calm < 4; i++) {
            usleep(50000);
            bool there = CGDisplayIsActive(*id);
            calm = there && (i >= 40 || has_size(*id, w, h)) ? calm + 1 : 0;
            CGDisplayConfigRef c;
            if (there && tries < 8 && (choose(*id, w, h, hz, dense) || put_back(before))) {
                calm = 0;
                tries++;
            } else if (!there && i % 20 == 19 && CGDisplayIsInMirrorSet(*id) && CGBeginDisplayConfiguration(&c) == kCGErrorSuccess) {
                CGConfigureDisplayMirrorOfDisplay(c, *id, kCGNullDirectDisplay);
                CGCompleteDisplayConfiguration(c, kCGConfigureForSession);
            }
        }
        if (!CGDisplayIsActive(*id)) {
            sm_say(err, errlen, @"macOS didn't bring up the new display.", 0);
            return NULL;
        }
        return (void *)CFBridgingRetain(v);
    }
}

void sm_extra_close(void *d) {
    CGDirectDisplayID id;
    @autoreleasepool {
        CGVirtualDisplay *v = CFBridgingRelease(d);
        id = v.displayID;
    } // it goes away with its last owner
    // The next one may follow at once, and the two should not get in each other's way.
    for (int i = 0; i < 40 && CGDisplayIsActive(id); i++) usleep(50000);
}

/* ---- copying a display ---- */

@interface SMCapture : NSObject <SCStreamOutput, SCStreamDelegate> {
  @public
    SCStream *stream;
    pthread_mutex_t lock;
    pthread_cond_t came;
    CVPixelBufferRef fresh;
    uint64_t at;
    NSError *over;

    /* The cursor: what is known, and a new look at it for whoever asks next. */
    int seed;
    double scale;
    bool looking;
    NSData *last, *next;
    int w, h, hot_x, hot_y;
}
@end

@implementation SMCapture
- (void)stream:(SCStream *)s didOutputSampleBuffer:(CMSampleBufferRef)b ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen || !CMSampleBufferIsValid(b)) return;
    NSArray<NSDictionary *> *about = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(b, false);
    NSNumber *status = about.firstObject[SCStreamFrameInfoStatus];
    CVPixelBufferRef f = CMSampleBufferGetImageBuffer(b);
    // The others only say that nothing has changed.
    if (!f || (status && status.integerValue != SCFrameStatusComplete)) return;
    CMTime t = CMTimeConvertScale(CMSampleBufferGetPresentationTimeStamp(b), 1000000, kCMTimeRoundingMethod_Default);
    pthread_mutex_lock(&lock);
    CVPixelBufferRelease(fresh);
    fresh = CVPixelBufferRetain(f);
    at = CMTIME_IS_VALID(t) && t.value > 0 ? (uint64_t)t.value : 0;
    pthread_cond_signal(&came);
    pthread_mutex_unlock(&lock);
}
- (void)stream:(SCStream *)s didStopWithError:(NSError *)e {
    pthread_mutex_lock(&lock);
    over = e;
    pthread_cond_signal(&came);
    pthread_mutex_unlock(&lock);
}
@end

#define CAP(c) ((__bridge SMCapture *)(void *)(c))

/* Waits for something that answers on another thread. */
static bool within(int seconds, void (^start)(void (^done)(void))) {
    dispatch_semaphore_t s = dispatch_semaphore_create(0);
    start(^{
        dispatch_semaphore_signal(s);
    });
    return dispatch_semaphore_wait(s, dispatch_time(DISPATCH_TIME_NOW, seconds * (int64_t)NSEC_PER_SEC)) == 0;
}

static void failed(char *err, size_t errlen, NSString *what, NSError *e) {
    if ([e.domain isEqualToString:SCStreamErrorDomain] && e.code == SCStreamErrorUserDeclined) {
        sm_say(err, errlen, @"macOS doesn't let SwiftScreen Host record the screen", 0);
    } else {
        sm_say(err, errlen, e ? [NSString stringWithFormat:@"%@: %@", what, e.localizedDescription] : what, e.code);
    }
}

sm_cap *sm_cap_open(uint32_t display, int w, int h, int hz, char *err, size_t errlen) {
    @autoreleasepool {
        __block SCDisplay *from = nil;
        __block NSError *why = nil;
        // A display that was just added takes a moment to turn up here.
        for (int i = 0; i < 40 && !from && why.code != SCStreamErrorUserDeclined; i++) {
            if (i) usleep(100000);
            bool answered = within(10, ^(void (^done)(void)) {
                [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                           onScreenWindowsOnly:NO
                                                             completionHandler:^(SCShareableContent *c, NSError *e) {
                                                                 for (SCDisplay *d in c.displays) {
                                                                     if (d.displayID == display) from = d;
                                                                 }
                                                                 why = e;
                                                                 done();
                                                             }];
            });
            if (!answered) break;
        }
        if (!from) {
            failed(err, errlen, @"the display can't be recorded", why);
            return NULL;
        }
        SCStreamConfiguration *c = [SCStreamConfiguration new];
        c.width = (size_t)w;
        c.height = (size_t)h;
        c.scalesToFit = YES;
        c.showsCursor = NO;
        c.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        c.colorMatrix = kCVImageBufferYCbCrMatrix_ITU_R_709_2;
        c.colorSpaceName = kCGColorSpaceSRGB;
        // A little less than a frame's time, or every other one gets dropped.
        c.minimumFrameInterval = CMTimeMake(4, hz * 5);
        c.queueDepth = 6;
        SMCapture *me = [SMCapture new];
        pthread_mutex_init(&me->lock, NULL);
        pthread_cond_init(&me->came, NULL);
        me->seed = -1;
        SCContentFilter *all = [[SCContentFilter alloc] initWithDisplay:from excludingWindows:@[]];
        me->stream = [[SCStream alloc] initWithFilter:all configuration:c delegate:me];
        dispatch_queue_attr_t fast = dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INTERACTIVE, 0);
        dispatch_queue_t q = dispatch_queue_create("org.swiftscreen.capture", fast);
        why = nil;
        bool ok = [me->stream addStreamOutput:me type:SCStreamOutputTypeScreen sampleHandlerQueue:q error:&why];
        if (ok) {
            ok = within(10, ^(void (^done)(void)) {
                [me->stream startCaptureWithCompletionHandler:^(NSError *e) {
                    why = e;
                    done();
                }];
            });
        }
        if (!ok || why) {
            failed(err, errlen, @"recording doesn't start", why);
            return NULL;
        }
        return (sm_cap *)CFBridgingRetain(me);
    }
}

int sm_cap_next(sm_cap *p, int ms, sm_frame **out, uint64_t *at_us, char *err, size_t errlen) {
    @autoreleasepool {
        SMCapture *c = CAP(p);
        struct timespec most = {ms / 1000, ms % 1000 * 1000000L};
        pthread_mutex_lock(&c->lock);
        while (!c->fresh && !c->over && ms > 0) {
            if (pthread_cond_timedwait_relative_np(&c->came, &c->lock, &most) != 0) break;
        }
        NSError *over = c->over;
        *out = c->fresh;
        *at_us = c->at;
        c->fresh = NULL;
        pthread_mutex_unlock(&c->lock);
        if (*out) return 1;
        if (!over) return 0;
        if ([over.domain isEqualToString:SCStreamErrorDomain] && over.code == SCStreamErrorUserStopped) return 2;
        failed(err, errlen, @"recording stopped", over);
        return -1;
    }
}

void sm_cap_close(sm_cap *p) {
    @autoreleasepool {
        SMCapture *c = CFBridgingRelease(p);
        within(3, ^(void (^done)(void)) {
            [c->stream stopCaptureWithCompletionHandler:^(NSError *e) {
                done();
            }];
        });
        pthread_mutex_lock(&c->lock);
        CVPixelBufferRelease(c->fresh);
        c->fresh = NULL;
        pthread_mutex_unlock(&c->lock);
    }
}

/* ---- the cursor ---- */

void sm_pointer(double *x, double *y) {
    CGEventRef e = CGEventCreate(NULL);
    CGPoint p = e ? CGEventGetLocation(e) : CGPointZero;
    if (e) CFRelease(e);
    *x = p.x;
    *y = p.y;
}

/* On the main thread, where cursors belong. */
static void look(SMCapture *c, double scale) {
    NSCursor *k = NSCursor.currentSystemCursor ?: NSCursor.arrowCursor;
    NSImage *i = k.image;
    double most = fmax(i.size.width, i.size.height);
    NSMutableData *d = nil;
    int w = 0, h = 0;
    if (most >= 1) {
        scale = fmin(scale, 512 / most);
        w = (int)fmin(512, ceil(i.size.width * scale));
        h = (int)fmin(512, ceil(i.size.height * scale));
        d = [NSMutableData dataWithLength:(NSUInteger)w * (NSUInteger)h * 4];
        CGColorSpaceRef s = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGBitmapInfo how = (CGBitmapInfo)kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little;
        CGContextRef g = CGBitmapContextCreate(d.mutableBytes, (size_t)w, (size_t)h, 8, (size_t)w * 4, s, how);
        CGColorSpaceRelease(s);
        if (g) {
            [NSGraphicsContext saveGraphicsState];
            NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithCGContext:g flipped:NO];
            NSRect all = NSMakeRect(0, h - i.size.height * scale, i.size.width * scale, i.size.height * scale);
            [i drawInRect:all fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1];
            [NSGraphicsContext restoreGraphicsState];
            CGContextRelease(g);
            uint8_t *p = d.mutableBytes;
            for (NSUInteger n = 0; n < d.length; n += 4) {
                unsigned a = p[n + 3];
                for (int j = 0; j < 3; j++) p[n + (NSUInteger)j] = a ? (uint8_t)MIN(255u, p[n + (NSUInteger)j] * 255u / a) : 0;
            }
        } else {
            d = nil;
        }
    }
    pthread_mutex_lock(&c->lock);
    if (d && !(c->w == w && [c->last isEqualToData:d])) {
        c->last = c->next = d;
        c->w = w;
        c->h = h;
        c->hot_x = (int)(k.hotSpot.x * scale);
        c->hot_y = (int)(k.hotSpot.y * scale);
    }
    c->looking = false;
    pthread_mutex_unlock(&c->lock);
}

int sm_cursor(sm_cap *p, double scale, int *w, int *h, int *hot_x, int *hot_y, uint8_t **bgra) {
    @autoreleasepool {
        // Changes whenever any app changes the cursor, but isn't official.
        static int (*seed)(void);
        static dispatch_once_t once;
        dispatch_once(&once, ^{
            seed = (int (*)(void))dlsym(RTLD_DEFAULT, "CGSCurrentCursorSeed");
        });
        int now = seed ? seed() : (int)(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 200000000);
        SMCapture *c = CAP(p);
        pthread_mutex_lock(&c->lock);
        if (!c->looking && (c->seed != now || c->scale != scale)) {
            c->looking = true;
            c->seed = now;
            c->scale = scale;
            // Never waits for the main thread, which may be waiting for us.
            dispatch_async(dispatch_get_main_queue(), ^{
                @autoreleasepool {
                    look(c, scale);
                }
            });
        }
        NSData *d = c->next;
        c->next = nil;
        *w = c->w;
        *h = c->h;
        *hot_x = c->hot_x;
        *hot_y = c->hot_y;
        pthread_mutex_unlock(&c->lock);
        *bgra = d ? malloc(d.length) : NULL;
        if (*bgra) memcpy(*bgra, d.bytes, d.length);
        return *bgra != NULL;
    }
}
