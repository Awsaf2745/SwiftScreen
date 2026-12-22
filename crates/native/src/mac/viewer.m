/* The window that shows the other computer's screen, and drawing in it. */
#import <CoreVideo/CoreVideo.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <pthread.h>
#import <stdatomic.h>
#import <unistd.h>
#include "mac.h"

/* ---- the window ---- */

/* The part of the window that has the picture. */
@interface SMVideo : NSView
@property(nonatomic) BOOL hide;
@end

@interface SMViewer : NSWindow <NSWindowDelegate>
@property(nonatomic) SMVideo *video;
@property(nonatomic) BOOL windowed;
/* The display it belongs on when it covers one. */
@property(nonatomic) CGDirectDisplayID place;
/* Whether the system has ever said that the window can be seen. Until then its
 * word isn't trusted, as a black screen is the worst that can happen. */
@property(nonatomic) BOOL seen;
@end

static SMViewer *viewer;
static _Atomic(uint32_t) shown_on; /* the display that the window is on */

static int pixel(double v, double k) { return (int)lround(v * k); }

static CGDirectDisplayID display_of(NSScreen *s) { return [s.deviceDescription[@"NSScreenNumber"] unsignedIntValue]; }

@implementation SMVideo
- (BOOL)isFlipped {
    return YES;
}
- (BOOL)isOpaque {
    return YES;
}
- (BOOL)acceptsFirstResponder {
    return YES;
}
- (BOOL)acceptsFirstMouse:(NSEvent *)e {
    return YES;
}
- (CALayer *)makeBackingLayer {
    CAMetalLayer *l = [CAMetalLayer layer];
    l.pixelFormat = MTLPixelFormatBGRA8Unorm;
    CGColorSpaceRef s = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    l.colorspace = s;
    CGColorSpaceRelease(s);
    l.opaque = YES;
    l.framebufferOnly = YES;
    return l;
}
- (void)fit {
    double k = self.window.backingScaleFactor;
    CGSize s = CGSizeMake(pixel(self.bounds.size.width, k), pixel(self.bounds.size.height, k));
    if (s.width < 1 || s.height < 1) return;
    CAMetalLayer *l = (CAMetalLayer *)self.layer;
    l.contentsScale = k;
    l.drawableSize = s;
    sm_push((sm_event){.kind = SM_LAYOUT});
}
- (void)setFrameSize:(NSSize)s {
    [super setFrameSize:s];
    [self fit];
}
- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    [self fit];
}
- (void)resetCursorRects {
    static NSCursor *none;
    if (!none) none = [[NSCursor alloc] initWithImage:[[NSImage alloc] initWithSize:NSMakeSize(16, 16)] hotSpot:NSZeroPoint];
    [self addCursorRect:self.bounds cursor:self.hide ? none : NSCursor.arrowCursor];
}
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    for (NSTrackingArea *t in self.trackingAreas) [self removeTrackingArea:t];
    NSTrackingAreaOptions o = NSTrackingMouseMoved | NSTrackingActiveAlways | NSTrackingInVisibleRect;
    [self addTrackingArea:[[NSTrackingArea alloc] initWithRect:NSZeroRect options:o owner:self userInfo:nil]];
}

- (void)tell:(int)kind of:(NSEvent *)e code:(int)code down:(int)down {
    NSPoint p = [self convertPoint:e.locationInWindow fromView:nil];
    double k = self.window.backingScaleFactor;
    sm_push((sm_event){.kind = kind, .code = code, .down = down, .x = p.x * k, .y = p.y * k});
}
- (void)mouseMoved:(NSEvent *)e {
    // While we have the keyboard, these come from anywhere on the desktop.
    if (NSPointInRect([self convertPoint:e.locationInWindow fromView:nil], self.bounds)) [self tell:SM_MOVE of:e code:0 down:0];
}
- (void)mouseDragged:(NSEvent *)e {
    [self tell:SM_MOVE of:e code:0 down:0];
}
- (void)rightMouseDragged:(NSEvent *)e {
    [self tell:SM_MOVE of:e code:0 down:0];
}
- (void)otherMouseDragged:(NSEvent *)e {
    [self tell:SM_MOVE of:e code:0 down:0];
}
- (void)mouseDown:(NSEvent *)e {
    [self tell:SM_BUTTON of:e code:0 down:1];
}
- (void)mouseUp:(NSEvent *)e {
    [self tell:SM_BUTTON of:e code:0 down:0];
}
- (void)rightMouseDown:(NSEvent *)e {
    [self tell:SM_BUTTON of:e code:1 down:1];
}
- (void)rightMouseUp:(NSEvent *)e {
    [self tell:SM_BUTTON of:e code:1 down:0];
}
- (void)otherMouseDown:(NSEvent *)e {
    [self tell:SM_BUTTON of:e code:(int)e.buttonNumber down:1];
}
- (void)otherMouseUp:(NSEvent *)e {
    [self tell:SM_BUTTON of:e code:(int)e.buttonNumber down:0];
}
- (void)scrollWheel:(NSEvent *)e {
    // A trackpad speaks of points, a mouse wheel of lines.
    double k = e.hasPreciseScrollingDeltas ? 2.5 : 120;
    sm_push((sm_event){.kind = SM_WHEEL, .x = -e.scrollingDeltaX * k, .y = e.scrollingDeltaY * k});
}
@end

@implementation SMViewer
- (BOOL)canBecomeKeyWindow {
    return YES;
}
- (BOOL)canBecomeMainWindow {
    return YES;
}
- (NSRect)constrainFrameRect:(NSRect)r toScreen:(NSScreen *)s {
    return self.windowed ? [super constrainFrameRect:r toScreen:s] : r;
}

/* Covers the screen, or becomes an ordinary window. */
- (void)arrange:(NSScreen *)s {
    NSRect all = s.frame;
    if (self.windowed) {
        self.styleMask = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable;
        self.level = NSNormalWindowLevel;
        NSApp.presentationOptions = NSApplicationPresentationDefault;
        NSSize size = NSMakeSize(fmin(1280, all.size.width * 0.8), fmin(720, all.size.height * 0.8));
        NSRect r = NSMakeRect(NSMidX(all) - size.width / 2, NSMidY(all) - size.height / 2, size.width, size.height);
        [self setFrame:[self frameRectForContentRect:r] display:YES];
        self.video.frame = self.contentView.bounds;
        self.video.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    } else {
        self.styleMask = NSWindowStyleMaskBorderless;
        self.video.autoresizingMask = NSViewNotSizable;
        [self setFrame:all display:YES];
        // Nothing of the picture goes beside the camera, where it would be cut.
        self.video.frame = NSMakeRect(0, 0, all.size.width, all.size.height - s.safeAreaInsets.top);
        NSApp.presentationOptions = NSApplicationPresentationHideDock | NSApplicationPresentationHideMenuBar;
        [self raise:NSApp.active];
    }
    [self makeFirstResponder:self.video];
    [self noteScreen];
}

/* Over the menu bar, but only while nobody works in another app. */
- (void)raise:(BOOL)up {
    if (!self.windowed) self.level = up ? NSMainMenuWindowLevel + 1 : NSNormalWindowLevel;
}

/* While displays come and go, macOS may push the window to another one. */
- (void)screensChanged:(NSNotification *)n {
    if (self.windowed) return;
    NSScreen *s = self.screen ?: NSScreen.screens.firstObject;
    for (NSScreen *i in NSScreen.screens) {
        if (display_of(i) == self.place) s = i;
    }
    [self arrange:s];
}
- (void)noteScreen {
    CGDirectDisplayID d = display_of(self.screen);
    if (d) atomic_store(&shown_on, d);
}
- (void)windowDidChangeScreen:(NSNotification *)n {
    [self noteScreen];
}
- (void)windowDidChangeOcclusionState:(NSNotification *)n {
    if (self.occlusionState & NSWindowOcclusionStateVisible) self.seen = YES;
    sm_push((sm_event){.kind = SM_LAYOUT});
}
- (BOOL)windowShouldClose:(NSWindow *)w {
    sm_push((sm_event){.kind = SM_CLOSED});
    return NO;
}
- (void)windowDidBecomeKey:(NSNotification *)n {
    sm_push((sm_event){.kind = SM_FRONT});
}
- (void)windowDidResignKey:(NSNotification *)n {
    sm_push((sm_event){.kind = SM_BLUR});
}
@end

/* Where the app's window is, or else the main display. */
static NSScreen *home(void) {
    NSWindow *w = sm_app_window();
    return (w.visible ? w.screen : nil) ?: NSScreen.screens.firstObject;
}

void sm_screen_mode(int *w, int *h, int *hz) {
    @autoreleasepool {
        NSScreen *s = viewer.screen ?: home();
        double k = s.backingScaleFactor, high = s.frame.size.height - s.safeAreaInsets.top;
        *w = pixel(s.frame.size.width, k);
        *h = pixel(high, k);
        if (*w > 4096 || *h > 2304) {
            // More than H.264 can do: a pixel for every point, then.
            *w = pixel(s.frame.size.width, 1);
            *h = pixel(high, 1);
        }
        *hz = (int)s.maximumFramesPerSecond;
    }
}

int sm_display_on(void) {
    @autoreleasepool {
        CGDirectDisplayID d = viewer ? atomic_load(&shown_on) : CGMainDisplayID();
        return !CGDisplayIsAsleep(d);
    }
}

void *sm_view_open(const char *title, int windowed) {
    @autoreleasepool {
        NSScreen *s = home();
        if (!s) return NULL;
        viewer = [[SMViewer alloc] initWithContentRect:s.frame styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
        viewer.releasedWhenClosed = NO;
        viewer.title = @(title);
        viewer.backgroundColor = NSColor.blackColor;
        viewer.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace | NSWindowCollectionBehaviorFullScreenAuxiliary;
        viewer.animationBehavior = NSWindowAnimationBehaviorNone;
        viewer.contentMinSize = NSMakeSize(320, 180);
        viewer.acceptsMouseMovedEvents = YES;
        viewer.windowed = windowed != 0;
        SMVideo *v = [SMVideo new];
        v.wantsLayer = YES;
        v.layerContentsRedrawPolicy = NSViewLayerContentsRedrawNever;
        viewer.video = v;
        [viewer.contentView addSubview:v];
        viewer.delegate = viewer;
        viewer.place = display_of(s);
        [viewer arrange:s];
        [NSNotificationCenter.defaultCenter addObserver:viewer
                                               selector:@selector(screensChanged:)
                                                   name:NSApplicationDidChangeScreenParametersNotification
                                                 object:nil];
        sm_view_front();
        return (__bridge void *)v.layer;
    }
}

void sm_view_front(void) {
    @autoreleasepool {
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        [NSApp activateIgnoringOtherApps:YES];
        [viewer raise:YES];
        if (viewer.miniaturized) [viewer deminiaturize:nil];
        [viewer makeKeyAndOrderFront:nil];
        [viewer orderFrontRegardless];
    }
}

void sm_view_close(void) {
    @autoreleasepool {
        [NSNotificationCenter.defaultCenter removeObserver:viewer];
        viewer.delegate = nil;
        [viewer close];
        viewer = nil;
        NSApp.presentationOptions = NSApplicationPresentationDefault;
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    }
}

void sm_view_size(int *w, int *h, double *scale) {
    @autoreleasepool {
        double k = viewer.backingScaleFactor;
        bool gone = viewer.miniaturized || (viewer.seen && !(viewer.occlusionState & NSWindowOcclusionStateVisible));
        NSSize s = gone ? NSZeroSize : viewer.video.bounds.size;
        *w = pixel(s.width, k);
        *h = pixel(s.height, k);
        *scale = k;
    }
}

void sm_view_toggle(void) {
    @autoreleasepool {
        viewer.windowed = !viewer.windowed;
        NSScreen *s = viewer.screen ?: home();
        viewer.place = display_of(s);
        [viewer arrange:s];
        [viewer makeKeyAndOrderFront:nil];
    }
}

void sm_view_hide_cursor(int hide) {
    viewer.video.hide = hide != 0;
    [viewer invalidateCursorRectsForView:viewer.video];
}

void sm_view_app_active(bool on) { [viewer raise:on]; }

/* The modifier keys report only their new state. Which of the two is meant is
 * in the lower bits, unless the event comes from a program. */
static int modifier_down(NSEvent *e) {
    static const struct {
        unsigned short code;
        unsigned long side, both, any;
    } keys[] = {
        {0x38, 0x02, 0x06, NSEventModifierFlagShift},   {0x3c, 0x04, 0x06, NSEventModifierFlagShift},
        {0x3b, 0x01, 0x2001, NSEventModifierFlagControl}, {0x3e, 0x2000, 0x2001, NSEventModifierFlagControl},
        {0x3a, 0x20, 0x60, NSEventModifierFlagOption},  {0x3d, 0x40, 0x60, NSEventModifierFlagOption},
        {0x37, 0x08, 0x18, NSEventModifierFlagCommand}, {0x36, 0x10, 0x18, NSEventModifierFlagCommand},
    };
    for (size_t i = 0; i < sizeof keys / sizeof *keys; i++) {
        if (keys[i].code != e.keyCode) continue;
        unsigned long f = e.modifierFlags;
        return (f & (f & keys[i].both ? keys[i].side : keys[i].any)) != 0;
    }
    return -1;
}

bool sm_view_takes(NSEvent *e) {
    // The usual way, Command shortcuts would act on this app, and the release
    // of a key that was pressed together with Command would never arrive.
    if (!viewer || NSApp.keyWindow != viewer) return false;
    if (e.type == NSEventTypeKeyDown || e.type == NSEventTypeKeyUp) {
        sm_push_key(e, e.type == NSEventTypeKeyDown);
        return true;
    }
    if (e.type == NSEventTypeFlagsChanged) {
        int down = modifier_down(e);
        if (e.keyCode == 0x39) { // Caps Lock comes once for each press
            sm_push_key(e, 1);
            sm_push_key(e, 0);
        } else if (down >= 0) {
            sm_push_key(e, down);
        }
        return true;
    }
    return false;
}

/* ---- drawing ---- */

enum { SLOTS = 4 };

@interface SMGpu : NSObject {
  @public
    CAMetalLayer *layer;
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    id<MTLRenderPipelineState> video, image;
    CVMetalTextureCacheRef cache;
    id<MTLTexture> target; /* instead of a layer */
    id<MTLTexture> slots[SLOTS];
    NSString *about;
    double width, height;

    /* The frame being drawn, and what has to stay until the GPU is done. */
    id<CAMetalDrawable> drawable;
    id<MTLCommandBuffer> commands;
    id<MTLRenderCommandEncoder> pass;
    NSMutableArray *keep;
    atomic_int failed;

    CVDisplayLinkRef link;
    uint32_t display;
    bool running;
    pthread_mutex_t lock;
    pthread_cond_t moved;
    uint64_t ticks, seen;
}
@end
@implementation SMGpu
@end

static NSString *const shaders = @"#include <metal_stdlib>\n"
                                  "using namespace metal;\n"
                                  "struct Corner { float4 at [[position]]; float2 uv; };\n"
                                  "vertex Corner corner(uint i [[vertex_id]], constant float4 &r [[buffer(0)]]) {\n"
                                  "    float2 c = float2(i & 1, i >> 1);\n"
                                  "    return { float4(r.xy + r.zw * c, 0, 1), c };\n"
                                  "}\n"
                                  "constexpr sampler smooth_(filter::linear, address::clamp_to_edge);\n"
                                  /* BT.709 in the limited range */
                                  "fragment float4 video(Corner v [[stage_in]], texture2d<float> luma [[texture(0)]],\n"
                                  "                      texture2d<float> chroma [[texture(1)]]) {\n"
                                  "    float y = (luma.sample(smooth_, v.uv).r - 0.0627451) * 1.1643836;\n"
                                  "    float2 c = chroma.sample(smooth_, v.uv).rg - 0.5019608;\n"
                                  "    return float4(y + 1.7927411 * c.y, y - 0.2132486 * c.x - 0.5329093 * c.y, y + 2.1124018 * c.x, 1);\n"
                                  "}\n"
                                  "fragment float4 image(Corner v [[stage_in]], texture2d<float> t [[texture(0)]]) {\n"
                                  "    return t.sample(smooth_, v.uv);\n"
                                  "}\n";

static id<MTLTexture> texture(SMGpu *g, MTLPixelFormat f, size_t w, size_t h) {
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:f width:w height:h mipmapped:NO];
    d.usage = MTLTextureUsageShaderRead;
    return [g->device newTextureWithDescriptor:d];
}

static id<MTLRenderPipelineState> pipeline(SMGpu *g, id<MTLLibrary> l, NSString *fragment, bool blend, NSError **why) {
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [l newFunctionWithName:@"corner"];
    d.fragmentFunction = [l newFunctionWithName:fragment];
    MTLRenderPipelineColorAttachmentDescriptor *c = d.colorAttachments[0];
    c.pixelFormat = MTLPixelFormatBGRA8Unorm;
    if (blend) {
        c.blendingEnabled = YES;
        c.sourceRGBBlendFactor = c.sourceAlphaBlendFactor = MTLBlendFactorOne;
        c.destinationRGBBlendFactor = c.destinationAlphaBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
    }
    return [g->device newRenderPipelineStateWithDescriptor:d error:why];
}

static CVReturn tick(CVDisplayLinkRef l, const CVTimeStamp *now, const CVTimeStamp *then, CVOptionFlags in, CVOptionFlags *out, void *user) {
    SMGpu *g = (__bridge SMGpu *)user;
    pthread_mutex_lock(&g->lock);
    g->ticks++;
    pthread_cond_signal(&g->moved);
    pthread_mutex_unlock(&g->lock);
    return kCVReturnSuccess;
}

sm_gpu *sm_gpu_open(void *layer, int w, int h, char *err, size_t errlen) {
    @autoreleasepool {
        SMGpu *g = [SMGpu new];
        pthread_mutex_init(&g->lock, NULL);
        pthread_cond_init(&g->moved, NULL);
        g->layer = (__bridge CAMetalLayer *)layer;
        // The device of the display that the window is on, if there are several.
        g->device = g->layer.preferredDevice ?: MTLCreateSystemDefaultDevice();
        if (!g->device) {
            sm_say(err, errlen, @"this Mac has no Metal", 0);
            return NULL;
        }
        NSError *why = nil;
        id<MTLLibrary> l = [g->device newLibraryWithSource:shaders options:nil error:&why];
        if (l) g->video = pipeline(g, l, @"video", false, &why);
        if (g->video) g->image = pipeline(g, l, @"image", true, &why);
        g->queue = [g->device newCommandQueue];
        if (!g->image || !g->queue) {
            sm_say(err, errlen, why.localizedDescription ?: @"Metal doesn't start", 0);
            return NULL;
        }
        CVMetalTextureCacheCreate(NULL, NULL, g->device, NULL, &g->cache);
        g->about = g->device.name;
        g->keep = [NSMutableArray new];
        if (g->layer) {
            g->layer.device = g->device;
            g->display = atomic_load(&shown_on);
            if (CVDisplayLinkCreateWithCGDisplay(g->display, &g->link) == kCVReturnSuccess) CVDisplayLinkSetOutputCallback(g->link, tick, (__bridge void *)g);
        } else {
            MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                                                         width:(NSUInteger)w
                                                                                        height:(NSUInteger)h
                                                                                     mipmapped:NO];
            d.usage = MTLTextureUsageRenderTarget;
            d.storageMode = MTLStorageModePrivate;
            g->target = [g->device newTextureWithDescriptor:d];
        }
        return (sm_gpu *)CFBridgingRetain(g);
    }
}

#define GPU(g) ((__bridge SMGpu *)(void *)(g))

const char *sm_gpu_about(sm_gpu *g) { return GPU(g)->about.UTF8String; }

void sm_gpu_wait(sm_gpu *p, int hz) {
    SMGpu *g = GPU(p);
    if (hz < 24) hz = 24;
    if (!g->link) {
        // Presenting still waits for the display.
        usleep(200);
        return;
    }
    uint32_t now = atomic_load(&shown_on);
    if (now != g->display) {
        g->display = now;
        CVDisplayLinkSetCurrentCGDisplay(g->link, now);
    }
    if (!g->running) g->running = CVDisplayLinkStart(g->link) == kCVReturnSuccess;
    struct timespec most = {0, (2500 / hz + 2) * 1000000L};
    pthread_mutex_lock(&g->lock);
    while (g->ticks == g->seen) {
        if (pthread_cond_timedwait_relative_np(&g->moved, &g->lock, &most) != 0) break;
    }
    g->seen = g->ticks;
    pthread_mutex_unlock(&g->lock);
}

void sm_gpu_rest(sm_gpu *p) {
    SMGpu *g = GPU(p);
    if (g->running) CVDisplayLinkStop(g->link);
    g->running = false;
}

int sm_gpu_begin(sm_gpu *p, int w, int h, uint32_t rgb) {
    @autoreleasepool {
        SMGpu *g = GPU(p);
        if (g->layer) g->drawable = [g->layer nextDrawable];
        id<MTLTexture> to = g->layer ? g->drawable.texture : g->target;
        if (!to) return 0;
        MTLRenderPassDescriptor *d = [MTLRenderPassDescriptor renderPassDescriptor];
        d.colorAttachments[0].texture = to;
        d.colorAttachments[0].loadAction = MTLLoadActionClear;
        d.colorAttachments[0].storeAction = MTLStoreActionStore;
        d.colorAttachments[0].clearColor = MTLClearColorMake((rgb >> 16 & 255) / 255.0, (rgb >> 8 & 255) / 255.0, (rgb & 255) / 255.0, 1);
        g->width = w;
        g->height = h;
        g->commands = [g->queue commandBuffer];
        g->pass = [g->commands renderCommandEncoderWithDescriptor:d];
        return g->pass != nil;
    }
}

/* One of a picture's planes as a texture: the very memory it was decoded to, or
 * a copy if that can't be had. */
static id<MTLTexture> plane(SMGpu *g, CVPixelBufferRef f, size_t i) {
    MTLPixelFormat format = i ? MTLPixelFormatRG8Unorm : MTLPixelFormatR8Unorm;
    size_t w = CVPixelBufferGetWidthOfPlane(f, i), h = CVPixelBufferGetHeightOfPlane(f, i);
    CVMetalTextureRef t = NULL;
    if (g->cache && CVMetalTextureCacheCreateTextureFromImage(NULL, g->cache, f, NULL, format, w, h, i, &t) == kCVReturnSuccess) {
        [g->keep addObject:CFBridgingRelease(t)];
        id<MTLTexture> m = CVMetalTextureGetTexture(t);
        if (m) return m;
    }
    id<MTLTexture> m = texture(g, format, w, h);
    if (CVPixelBufferLockBaseAddress(f, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return nil;
    [m replaceRegion:MTLRegionMake2D(0, 0, w, h)
         mipmapLevel:0
           withBytes:CVPixelBufferGetBaseAddressOfPlane(f, i)
         bytesPerRow:CVPixelBufferGetBytesPerRowOfPlane(f, i)];
    CVPixelBufferUnlockBaseAddress(f, kCVPixelBufferLock_ReadOnly);
    return m;
}

static void quad(SMGpu *g, id<MTLRenderPipelineState> how, double x, double y, double w, double h) {
    // Metal's own coordinates run from -1 to 1, upwards.
    float r[4] = {(float)(x / g->width * 2 - 1), (float)(1 - y / g->height * 2), (float)(w / g->width * 2), (float)(-h / g->height * 2)};
    [g->pass setRenderPipelineState:how];
    [g->pass setVertexBytes:r length:sizeof r atIndex:0];
    [g->pass drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
}

int sm_gpu_picture(sm_gpu *p, sm_frame *f, int x, int y, int w, int h) {
    @autoreleasepool {
        SMGpu *g = GPU(p);
        if (CVPixelBufferGetPlaneCount(f) != 2) return 0;
        id<MTLTexture> luma = plane(g, f, 0), chroma = plane(g, f, 1);
        if (!luma || !chroma) return 0;
        [g->keep addObject:(__bridge id)f];
        [g->pass setFragmentTexture:luma atIndex:0];
        [g->pass setFragmentTexture:chroma atIndex:1];
        quad(g, g->video, x, y, w, h);
        return 1;
    }
}

void sm_gpu_image(sm_gpu *p, int slot, int w, int h, const uint8_t *bgra) {
    @autoreleasepool {
        // Always a new texture, as the GPU may still be busy with the old one.
        id<MTLTexture> t = texture(GPU(p), MTLPixelFormatBGRA8Unorm, (size_t)w, (size_t)h);
        [t replaceRegion:MTLRegionMake2D(0, 0, (NSUInteger)w, (NSUInteger)h) mipmapLevel:0 withBytes:bgra bytesPerRow:(NSUInteger)w * 4];
        GPU(p)->slots[slot] = t;
    }
}

void sm_gpu_draw(sm_gpu *p, int slot, float x, float y, float w, float h) {
    @autoreleasepool {
        SMGpu *g = GPU(p);
        if (!g->slots[slot]) return;
        [g->pass setFragmentTexture:g->slots[slot] atIndex:0];
        quad(g, g->image, x, y, w, h);
    }
}

int sm_gpu_present(sm_gpu *p) {
    @autoreleasepool {
        SMGpu *g = GPU(p);
        [g->pass endEncoding];
        if (g->drawable) [g->commands presentDrawable:g->drawable];
        NSArray *busy = g->keep;
        id<MTLCommandBuffer> now = g->commands;
        [now addCompletedHandler:^(id<MTLCommandBuffer> b) {
            (void)busy;
            if (b.status == MTLCommandBufferStatusError) atomic_fetch_add(&g->failed, 1);
            else atomic_store(&g->failed, 0);
        }];
        [now commit];
        if (g->target) [now waitUntilCompleted];
        g->keep = [NSMutableArray new];
        g->pass = nil;
        g->commands = nil;
        g->drawable = nil;
        return atomic_load(&g->failed) < 30;
    }
}

void sm_gpu_read(sm_gpu *p, int x, int y, uint8_t *rgba) {
    @autoreleasepool {
        SMGpu *g = GPU(p);
        id<MTLBuffer> to = [g->device newBufferWithLength:256 options:MTLResourceStorageModeShared];
        id<MTLCommandBuffer> c = [g->queue commandBuffer];
        id<MTLBlitCommandEncoder> b = [c blitCommandEncoder];
        [b copyFromTexture:g->target
                         sourceSlice:0
                         sourceLevel:0
                        sourceOrigin:MTLOriginMake((NSUInteger)x, (NSUInteger)y, 0)
                          sourceSize:MTLSizeMake(1, 1, 1)
                            toBuffer:to
                   destinationOffset:0
              destinationBytesPerRow:256
            destinationBytesPerImage:256];
        [b endEncoding];
        [c commit];
        [c waitUntilCompleted];
        const uint8_t *v = to.contents;
        rgba[0] = v[2];
        rgba[1] = v[1];
        rgba[2] = v[0];
        rgba[3] = v[3];
    }
}

void sm_gpu_close(sm_gpu *p) {
    @autoreleasepool {
        sm_gpu_rest(p);
        SMGpu *g = CFBridgingRelease(p);
        if (g->link) CVDisplayLinkRelease(g->link);
        if (g->cache) CFRelease(g->cache);
        g->cache = NULL;
    }
}
