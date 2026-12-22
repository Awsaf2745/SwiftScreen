// Temporary: finds out why macOS doesn't list some extra displays.
#import <AppKit/AppKit.h>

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

static NSString *one(CGDirectDisplayID d) {
    CGDisplayModeRef m = CGDisplayCopyDisplayMode(d);
    CGRect r = CGDisplayBounds(d);
    NSDictionary *o = @{(__bridge NSString *)kCGDisplayShowDuplicateLowResolutionModes : @YES};
    NSArray *all = CFBridgingRelease(CGDisplayCopyAllDisplayModes(d, (__bridge CFDictionaryRef)o));
    NSMutableString *t = [NSMutableString stringWithFormat:@"%u v%x p%x s%x active%d online%d asleep%d set%d mirrors%d hw%d main%d at %g %g %g %g ", d, CGDisplayVendorNumber(d),
        CGDisplayModelNumber(d), CGDisplaySerialNumber(d), CGDisplayIsActive(d), CGDisplayIsOnline(d), CGDisplayIsAsleep(d), CGDisplayIsInMirrorSet(d),
        (int)CGDisplayMirrorsDisplay(d), CGDisplayIsInHWMirrorSet(d), CGDisplayIsMain(d), r.origin.x, r.origin.y, r.size.width, r.size.height];
    if (m) {
        [t appendFormat:@"mode %zux%zu (%zux%zu) %g", CGDisplayModeGetWidth(m), CGDisplayModeGetHeight(m), CGDisplayModeGetPixelWidth(m), CGDisplayModeGetPixelHeight(m), CGDisplayModeGetRefreshRate(m)];
        CGDisplayModeRelease(m);
    } else {
        [t appendString:@"mode NONE"];
    }
    [t appendFormat:@" of %lu:", all.count];
    for (NSObject *x in all) {
        CGDisplayModeRef k = (__bridge CGDisplayModeRef)x;
        if (all.count < 8) [t appendFormat:@" %zux%zu(%zu)@%g", CGDisplayModeGetWidth(k), CGDisplayModeGetHeight(k), CGDisplayModeGetPixelWidth(k), CGDisplayModeGetRefreshRate(k)];
    }
    return t;
}

static NSString *state(CGDirectDisplayID mine) {
    CGDirectDisplayID a[16], o[16];
    uint32_t na = 0, no = 0;
    CGError ea = CGGetActiveDisplayList(16, a, &na), eo = CGGetOnlineDisplayList(16, o, &no);
    NSMutableString *t = [NSMutableString stringWithFormat:@"  active(%d):", ea];
    for (uint32_t i = 0; i < na; i++) [t appendFormat:@" %u", a[i]];
    [t appendFormat:@"  online(%d):", eo];
    bool seen = false;
    for (uint32_t i = 0; i < no; i++) {
        [t appendFormat:@" %u", o[i]];
        seen |= o[i] == mine;
    }
    for (uint32_t i = 0; i < no; i++) [t appendFormat:@"\n    %@", one(o[i])];
    if (mine && !seen) [t appendFormat:@"\n    mine: %@", one(mine)];
    return t;
}

static CGVirtualDisplay *made;
static CGDirectDisplayID make(int w, int h) {
    @autoreleasepool {
        CGVirtualDisplayDescriptor *d = [NSClassFromString(@"CGVirtualDisplayDescriptor") new];
        d.queue = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
        d.name = @"Probe";
        d.whitePoint = CGPointMake(0.3125, 0.3291);
        d.redPrimary = CGPointMake(0.6797, 0.3203);
        d.greenPrimary = CGPointMake(0.2559, 0.6983);
        d.bluePrimary = CGPointMake(0.1494, 0.0557);
        d.maxPixelsWide = (unsigned)w;
        d.maxPixelsHigh = (unsigned)h;
        d.sizeInMillimeters = CGSizeMake(25.4 * w / 110, 25.4 * h / 110);
        d.vendorID = 0x5353;
        d.productID = 2;
        unsigned s = (unsigned)w << 16 | (unsigned)h;
        if ([d respondsToSelector:@selector(setSerialNum:)]) d.serialNum = s;
        if ([d respondsToSelector:@selector(setSerialNumber:)]) d.serialNumber = s;
        made = [[NSClassFromString(@"CGVirtualDisplay") alloc] initWithDescriptor:d];
        CGVirtualDisplaySettings *t = [NSClassFromString(@"CGVirtualDisplaySettings") new];
        t.modes = @[ [[NSClassFromString(@"CGVirtualDisplayMode") alloc] initWithWidth:(unsigned)w height:(unsigned)h refreshRate:60] ];
        printf("  made %u: %d\n", made.displayID, [made applySettings:t]);
        return made.displayID;
    }
}

static CGError place(CGDirectDisplayID d, int x, int y) {
    CGDisplayConfigRef c;
    CGBeginDisplayConfiguration(&c);
    CGConfigureDisplayOrigin(c, d, x, y);
    return CGCompleteDisplayConfiguration(c, kCGConfigurePermanently);
}

static CGError mode(CGDirectDisplayID d, size_t w, size_t h, bool whole) {
    NSArray *all = CFBridgingRelease(CGDisplayCopyAllDisplayModes(d, NULL));
    for (NSObject *x in all) {
        CGDisplayModeRef k = (__bridge CGDisplayModeRef)x;
        if (CGDisplayModeGetPixelWidth(k) != w || CGDisplayModeGetPixelHeight(k) != h) continue;
        if (!whole) return CGDisplaySetDisplayMode(d, k, NULL);
        CGDisplayConfigRef c;
        CGBeginDisplayConfiguration(&c);
        CGConfigureDisplayWithDisplayMode(c, d, k, NULL);
        return CGCompleteDisplayConfiguration(c, kCGConfigurePermanently);
    }
    return -1;
}

static bool there(CGDirectDisplayID d) {
    CGDirectDisplayID o[16];
    uint32_t n = 0;
    CGGetOnlineDisplayList(16, o, &n);
    for (uint32_t i = 0; i < n; i++) if (o[i] == d) return true;
    return false;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        setvbuf(stdout, NULL, _IOLBF, 0);
        NSString *what = argc > 1 ? @(argv[1]) : @"";
        CGDirectDisplayID d = argc > 2 ? (CGDirectDisplayID)atoi(argv[2]) : 0;
        if ([what isEqual:@"list"]) return printf("%s\n", state(0).UTF8String), 0;
        if ([what isEqual:@"outplace"]) return printf("  outside placed: %d\n", place(d, 100, 1080)), 0;
        if ([what isEqual:@"outmode"]) return printf("  outside mode: %d\n", mode(d, 1280, 720, true)), 0;
        if ([what isEqual:@"see"]) return printf("  outside: still there: %d\n", there(d)), 0;
        if ([what isEqual:@"asked"]) printf("%s\n", state(0).UTF8String);
        NSArray *old = [what isEqual:@"main"] ? CFBridgingRelease(CGDisplayCopyAllDisplayModes(CGMainDisplayID(), NULL)) : nil;
        d = make(1920, 1080);
        for (int i = 0; i < 40 && !CGDisplayIsActive(d); i++) usleep(50000);
        usleep(500000);
        if ([what isEqual:@"asked"]) printf("%s\n  pixels wide %zu\n", state(d).UTF8String, CGDisplayPixelsWide(d));
        if ([what isEqual:@"place"]) printf("  placed: %d\n", place(d, 100, 1080));
        if ([what isEqual:@"mode"]) printf("  mode: %d\n", mode(d, 1280, 720, false));
        if ([what isEqual:@"main"]) printf("  %lu modes, main's mode: %d\n", old.count, mode(CGMainDisplayID(), 1024, 768, true));
        if ([what hasPrefix:@"by"]) {
            NSTask *t = [NSTask new];
            t.executableURL = [NSURL fileURLWithPath:@(argv[0])];
            t.arguments = @[ [what stringByReplacingOccurrencesOfString:@"by" withString:@"out"], [NSString stringWithFormat:@"%u", d] ];
            [t launchAndReturnError:NULL];
            [t waitUntilExit];
        }
        usleep(700000);
        NSDate *start = NSDate.date;
        made = nil;
        while (there(d) && -start.timeIntervalSinceNow < 3) usleep(20000);
        printf("  released: %s after %.2f s\n", there(d) ? "STILL THERE" : "gone", -start.timeIntervalSinceNow);
        if (there(d)) {
            NSTask *t = [NSTask new];
            t.executableURL = [NSURL fileURLWithPath:@(argv[0])];
            t.arguments = @[ @"see", [NSString stringWithFormat:@"%u", d] ];
            [t launchAndReturnError:NULL];
            [t waitUntilExit];
        }
    }
    return 0;
}
