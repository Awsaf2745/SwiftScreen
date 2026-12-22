/* The app itself: its events, its window, its menus and its menu bar icon. */
#import <QuartzCore/QuartzCore.h>
#import <pthread.h>
#import <stdatomic.h>
#include "mac.h"

/* ---- events ---- */

enum { RING = 1979, ROOM = 256 };

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static sm_event queue[ROOM];
static unsigned first, count;
static atomic_bool rung, waiting;

void sm_ring(void) {
    if (atomic_exchange(&rung, true)) return;
    @autoreleasepool {
        NSEvent *e = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                        location:NSZeroPoint
                                   modifierFlags:0
                                       timestamp:0
                                    windowNumber:0
                                         context:nil
                                         subtype:RING
                                           data1:0
                                           data2:0];
        [NSApp postEvent:e atStart:YES];
    }
}

void sm_push(sm_event e) {
    pthread_mutex_lock(&lock);
    sm_event *last = count ? &queue[(first + count - 1) % ROOM] : NULL;
    if (last && e.kind == SM_MOVE && last->kind == SM_MOVE) {
        *last = e; // only where it got to matters
    } else if (count < ROOM) {
        queue[(first + count++) % ROOM] = e;
    }
    pthread_mutex_unlock(&lock);
    // Some news comes while we wait, without an event of its own.
    if (atomic_load(&waiting)) sm_ring();
}

void sm_push_key(NSEvent *e, int down) {
    int code = sm_key_place(e.keyCode, CGEventGetIntegerValueField(e.CGEvent, kCGKeyboardEventKeyboardType));
    sm_event k = {.kind = SM_KEY, .code = code, .down = down, .flags = (uint32_t)e.modifierFlags};
    bool typed = e.type == NSEventTypeKeyDown || e.type == NSEventTypeKeyUp;
    NSString *s = !typed ? nil : (e.modifierFlags & (NSEventModifierFlagControl | NSEventModifierFlagOption)) ? e.charactersIgnoringModifiers : e.characters;
    if (![s getCString:k.text maxLength:sizeof k.text encoding:NSUTF8StringEncoding]) k.text[0] = 0;
    sm_push(k);
}

static int pop(sm_event *out) {
    pthread_mutex_lock(&lock);
    int any = count > 0;
    if (any) {
        *out = queue[first];
        first = (first + 1) % ROOM;
        count--;
    }
    pthread_mutex_unlock(&lock);
    return any;
}

int sm_next(sm_event *out, int ms) {
    @autoreleasepool {
        if (pop(out)) return 1;
        if (atomic_exchange(&rung, false)) ms = 0;
        NSDate *until = ms < 0 ? NSDate.distantFuture : [NSDate dateWithTimeIntervalSinceNow:ms / 1000.0];
        for (;;) {
            @autoreleasepool {
                atomic_store(&waiting, true);
                NSEvent *e = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:until inMode:NSDefaultRunLoopMode dequeue:YES];
                atomic_store(&waiting, false);
                bool ring = e.type == NSEventTypeApplicationDefined && e.subtype == RING;
                if (ring) atomic_store(&rung, false);
                if (e && !ring && !sm_view_takes(e)) {
                    [NSApp sendEvent:e];
                    [NSApp updateWindows];
                }
                if (pop(out)) return 1;
                if (!e || ring) return 0;
            }
        }
    }
}

/* ---- the app's window ---- */

/* Shows what the Rust side painted, and passes on what happens in it. */
@interface SMPanel : NSView
@property(nonatomic) id image;
@property(nonatomic) BOOL hand;
@end

@implementation SMPanel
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
- (BOOL)wantsUpdateLayer {
    return YES;
}
- (void)updateLayer {
    self.layer.contents = self.image;
}
- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    sm_push((sm_event){.kind = SM_LAYOUT});
}
- (void)resetCursorRects {
    [self addCursorRect:self.bounds cursor:self.hand ? NSCursor.pointingHandCursor : NSCursor.arrowCursor];
}
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    for (NSTrackingArea *t in self.trackingAreas) [self removeTrackingArea:t];
    NSTrackingAreaOptions o = NSTrackingMouseMoved | NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect;
    [self addTrackingArea:[[NSTrackingArea alloc] initWithRect:NSZeroRect options:o owner:self userInfo:nil]];
}
- (void)tell:(int)kind of:(NSEvent *)e down:(int)down {
    NSPoint p = [self convertPoint:e.locationInWindow fromView:nil];
    sm_push((sm_event){.kind = kind, .down = down, .x = p.x, .y = p.y});
}
- (void)mouseMoved:(NSEvent *)e {
    if (NSPointInRect([self convertPoint:e.locationInWindow fromView:nil], self.bounds)) [self tell:SM_MOVE of:e down:0];
}
- (void)mouseDragged:(NSEvent *)e {
    [self tell:SM_MOVE of:e down:0];
}
- (void)mouseEntered:(NSEvent *)e {
}
- (void)mouseExited:(NSEvent *)e {
    sm_push((sm_event){.kind = SM_LEAVE});
}
- (void)mouseDown:(NSEvent *)e {
    [self tell:SM_BUTTON of:e down:1];
}
- (void)mouseUp:(NSEvent *)e {
    [self tell:SM_BUTTON of:e down:0];
}
- (void)keyDown:(NSEvent *)e {
    sm_push_key(e, 1);
}
- (void)paste:(id)sender {
    sm_push((sm_event){.kind = SM_PASTE});
}
@end

/* ---- the app ---- */

@interface SMApp : NSObject <NSApplicationDelegate, NSWindowDelegate>
@property(nonatomic, copy) NSString *name;
@property(nonatomic) NSStatusItem *item;
@property(nonatomic) NSPopover *popover;
@property(nonatomic) NSWindow *window;
@property(nonatomic) SMPanel *panel;
@property(nonatomic) id<NSObject> life;
@end

static SMApp *app;

static NSMenuItem *entry(NSMenu *m, NSString *title, id target, SEL action, NSString *key) {
    NSMenuItem *i = [m addItemWithTitle:title action:action keyEquivalent:key];
    i.target = target;
    return i;
}

@implementation SMApp
- (void)makeMenus:(BOOL)client {
    NSMenu *bar = [NSMenu new];
    NSMenu * (^sub)(NSString *) = ^(NSString *title) {
        NSMenu *m = [[NSMenu alloc] initWithTitle:title];
        [bar addItemWithTitle:title action:nil keyEquivalent:@""].submenu = m;
        return m;
    };
    NSMenu *m = sub(self.name);
    entry(m, [@"Hide " stringByAppendingString:self.name], NSApp, @selector(hide:), @"h");
    [m addItem:NSMenuItem.separatorItem];
    entry(m, [@"Quit " stringByAppendingString:self.name], self, @selector(quit:), @"q");
    entry(sub(@"Edit"), @"Paste", nil, @selector(paste:), @"v");
    entry(sub(@"Window"), @"Close", nil, @selector(performClose:), @"w");
    NSApp.mainMenu = bar;

    self.item = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    NSImage *icon = [NSImage imageWithSystemSymbolName:client ? @"display" : @"display.2" accessibilityDescription:self.name];
    self.item.button.image = icon ?: [NSImage imageNamed:NSImageNameComputer];
    self.item.button.toolTip = self.name;
    NSMenu *own = [NSMenu new];
    entry(own, [@"Open " stringByAppendingString:self.name], self, @selector(show:), @"");
    [own addItem:NSMenuItem.separatorItem];
    entry(own, @"Quit", self, @selector(quit:), @"");
    self.item.menu = own;
}

- (void)show:(id)sender {
    sm_push((sm_event){.kind = SM_SHOW});
}
- (void)quit:(id)sender {
    sm_push((sm_event){.kind = SM_QUIT});
}
/* What the system sends before it logs out, restarts or shuts down, too. */
- (void)quitEvent:(NSAppleEventDescriptor *)e reply:(NSAppleEventDescriptor *)r {
    [self quit:nil];
}
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)a {
    [self quit:nil]; // the Rust side ends the program, after tidying up
    return NSTerminateCancel;
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)a hasVisibleWindows:(BOOL)any {
    [self show:nil];
    return NO;
}
- (BOOL)applicationSupportsSecureRestorableState:(NSApplication *)a {
    return YES;
}
- (void)applicationDidBecomeActive:(NSNotification *)n {
    sm_view_app_active(true);
}
- (void)applicationDidResignActive:(NSNotification *)n {
    sm_view_app_active(false);
}

- (BOOL)windowShouldClose:(NSWindow *)w {
    sm_window_show(0);
    sm_push((sm_event){.kind = SM_CLOSED});
    return NO;
}
- (void)windowDidBecomeKey:(NSNotification *)n {
    sm_push((sm_event){.kind = SM_FRONT});
}

- (void)tell:(NSString *)text {
    NSView *button = self.item.button;
    if (!button.window) return;
    [self.popover close];
    NSTextField *label = [NSTextField wrappingLabelWithString:text];
    label.preferredMaxLayoutWidth = 260;
    label.translatesAutoresizingMaskIntoConstraints = NO;
    NSView *box = [NSView new];
    [box addSubview:label];
    [NSLayoutConstraint activateConstraints:@[
        [label.leadingAnchor constraintEqualToAnchor:box.leadingAnchor constant:14],
        [label.trailingAnchor constraintEqualToAnchor:box.trailingAnchor constant:-14],
        [label.topAnchor constraintEqualToAnchor:box.topAnchor constant:12],
        [label.bottomAnchor constraintEqualToAnchor:box.bottomAnchor constant:-12],
    ]];
    NSViewController *c = [NSViewController new];
    c.view = box;
    NSPopover *p = [NSPopover new];
    p.contentViewController = c;
    self.popover = p;
    [p showRelativeToRect:button.bounds ofView:button preferredEdge:NSRectEdgeMinY];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 7 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        [p close];
    });
}
@end

void sm_start(const char *name, int client) {
    if (app) return;
    @autoreleasepool {
        [NSApplication sharedApplication];
        app = [SMApp new];
        app.name = @(name);
        NSApp.delegate = app;
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [app makeMenus:client != 0];
        [NSApp finishLaunching];
        // The usual answer would be to terminate at once, or to refuse to.
        [NSAppleEventManager.sharedAppleEventManager setEventHandler:app
                                                         andSelector:@selector(quitEvent:reply:)
                                                       forEventClass:kCoreEventClass
                                                          andEventID:kAEQuitApplication];
        // Without this the system slows us down while the window is closed.
        app.life = [NSProcessInfo.processInfo beginActivityWithOptions:NSActivityUserInitiatedAllowingIdleSystemSleep
                                                                reason:@"Waiting for the other computer"];
    }
}

NSWindow *sm_app_window(void) { return app.window; }

void sm_window_open(int w, int h) {
    @autoreleasepool {
        NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable;
        NSWindow *win = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, w, h) styleMask:style backing:NSBackingStoreBuffered defer:NO];
        win.releasedWhenClosed = NO;
        win.title = app.name;
        win.titleVisibility = NSWindowTitleHidden;
        win.titlebarAppearsTransparent = YES;
        win.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
        win.backgroundColor = [NSColor colorWithSRGBRed:0x15 / 255.0 green:0x18 / 255.0 blue:0x1d / 255.0 alpha:1];
        win.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace | NSWindowCollectionBehaviorFullScreenNone;
        win.acceptsMouseMovedEvents = YES;
        SMPanel *p = [SMPanel new];
        p.wantsLayer = YES;
        win.contentView = p;
        win.delegate = app;
        [win makeFirstResponder:p];
        [win center];
        app.window = win;
        app.panel = p;
    }
}

void sm_window_show(int on) {
    @autoreleasepool {
        if (on) {
            // Only while there is a window is there reason to be in the Dock.
            [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
            [NSApp activateIgnoringOtherApps:YES];
            [app.window makeKeyAndOrderFront:nil];
            [app.window orderFrontRegardless];
        } else {
            [app.window orderOut:nil];
            [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        }
    }
}

double sm_window_scale(void) {
    double k = app.window.backingScaleFactor;
    return k > 0 ? k : 1;
}

void sm_window_paint(ss_paint *p) {
    @autoreleasepool {
        app.panel.image = CFBridgingRelease(sm_paint_image(p));
        if (getenv("SS_PAINT_OLD")) { // DIAGNOSIS
            app.panel.needsDisplay = YES;
            return;
        }
        [CATransaction begin];
        CATransaction.disableActions = YES;
        app.panel.layer.contents = app.panel.image;
        [CATransaction commit];
        [CATransaction flush];
    }
}

void sm_window_hand(int on) {
    app.panel.hand = on != 0;
    [app.window invalidateCursorRectsForView:app.panel];
}

void sm_window_close(void) {
    @autoreleasepool {
        app.window.delegate = nil;
        [app.window close];
        app.window = nil;
        app.panel = nil;
    }
}

void sm_notice(const char *text) {
    @autoreleasepool {
        NSString *s = @(text);
        // The menu bar needs a moment to place a new icon.
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC / 2), dispatch_get_main_queue(), ^{
            [app tell:s];
        });
    }
}
