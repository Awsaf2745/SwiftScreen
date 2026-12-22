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

int main(int argc, char **argv) {
    @autoreleasepool {
        setvbuf(stdout, NULL, _IOLBF, 0);
        if (argc == 2) { // another process looks at it
            printf("  seen from outside:\n%s\n", state(0).UTF8String);
            return 0;
        }
        int v[9] = {0};
        for (int i = 1; i < argc && i < 9; i++) v[i] = atoi(argv[i]);
        int w = v[1], h = v[2], hz = v[3], dense = v[4], serial = v[5], mw = v[6], mh = v[7];
        double ppi = v[8] ? v[8] : dense ? 220 : 110;
        NSDate *start = NSDate.date;
        CGVirtualDisplayDescriptor *d = [NSClassFromString(@"CGVirtualDisplayDescriptor") new];
        d.queue = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
        d.name = @"Probe";
        d.whitePoint = CGPointMake(0.3125, 0.3291);
        d.redPrimary = CGPointMake(0.6797, 0.3203);
        d.greenPrimary = CGPointMake(0.2559, 0.6983);
        d.bluePrimary = CGPointMake(0.1494, 0.0557);
        d.maxPixelsWide = (unsigned)(mw ? mw : w);
        d.maxPixelsHigh = (unsigned)(mh ? mh : h);
        d.sizeInMillimeters = CGSizeMake(25.4 * w / ppi, 25.4 * h / ppi);
        d.vendorID = 0x5353;
        d.productID = 2;
        unsigned s = serial ? (unsigned)serial : (unsigned)w << 16 | (unsigned)h;
        if ([d respondsToSelector:@selector(setSerialNum:)]) d.serialNum = s;
        if ([d respondsToSelector:@selector(setSerialNumber:)]) d.serialNumber = s;
        d.terminationHandler = ^(id a, id b) { printf("  %.2f terminated\n", -start.timeIntervalSinceNow); };
        CGVirtualDisplay *x = [[NSClassFromString(@"CGVirtualDisplay") alloc] initWithDescriptor:d];
        CGVirtualDisplaySettings *t = [NSClassFromString(@"CGVirtualDisplaySettings") new];
        t.hiDPI = (unsigned)dense;
        t.modes = @[ [[NSClassFromString(@"CGVirtualDisplayMode") alloc] initWithWidth:(unsigned)(dense ? w / 2 : w) height:(unsigned)(dense ? h / 2 : h) refreshRate:hz] ];
        bool ok = [x applySettings:t];
        printf("  %.2f display %u, settings taken: %d\n", -start.timeIntervalSinceNow, x.displayID, ok);
        NSString *last = nil;
        bool undone = false;
        while (-start.timeIntervalSinceNow < 3) {
            NSString *now = state(x.displayID);
            if (![now isEqualToString:last]) printf("  %.2f\n%s\n", -start.timeIntervalSinceNow, now.UTF8String);
            last = now;
            if (!undone && -start.timeIntervalSinceNow > 1.7 && CGDisplayIsInMirrorSet(x.displayID)) {
                undone = true;
                CGDisplayConfigRef c;
                CGError e = CGBeginDisplayConfiguration(&c);
                CGError f = CGConfigureDisplayMirrorOfDisplay(c, x.displayID, kCGNullDirectDisplay);
                CGError g = CGCompleteDisplayConfiguration(c, kCGConfigureForSession);
                printf("  %.2f no mirroring: %d %d %d\n", -start.timeIntervalSinceNow, e, f, g);
            }
            usleep(50000);
        }
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.2, false);
        NSString *now = state(x.displayID);
        if (![now isEqualToString:last]) printf("  after a run loop:\n%s\n", now.UTF8String);
    }
    return 0;
}
