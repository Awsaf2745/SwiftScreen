/* Playing mouse and keyboard on this Mac, and what is known about them. */
#import <Carbon/Carbon.h>
#import <IOKit/hidsystem/IOHIDLib.h>
#include "mac.h"

static CGEventSourceRef source(void) {
    static CGEventSourceRef s;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        s = CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
        // Otherwise the Mac's own mouse stops for a moment after each event.
        if (s) CGEventSourceSetLocalEventsSuppressionInterval(s, 0);
    });
    return s;
}

static void post(CGEventRef e, uint64_t flags) {
    if (!e) return;
    // Arrows and function keys bring two flags of their own.
    uint64_t own = CGEventGetFlags(e) & (kCGEventFlagMaskSecondaryFn | kCGEventFlagMaskNumericPad);
    CGEventSetFlags(e, own | flags | kCGEventFlagMaskNonCoalesced);
    CGEventPost(kCGHIDEventTap, e);
    CFRelease(e);
}

void sm_mouse(int what, int button, double x, double y, double dx, double dy, int clicks, uint64_t flags) {
    static const CGEventType types[4][3] = {
        {kCGEventMouseMoved, kCGEventMouseMoved, kCGEventMouseMoved},
        {kCGEventLeftMouseDown, kCGEventRightMouseDown, kCGEventOtherMouseDown},
        {kCGEventLeftMouseUp, kCGEventRightMouseUp, kCGEventOtherMouseUp},
        {kCGEventLeftMouseDragged, kCGEventRightMouseDragged, kCGEventOtherMouseDragged},
    };
    CGEventRef e = CGEventCreateMouseEvent(source(), types[what][button > 2 ? 2 : button], CGPointMake(x, y), (CGMouseButton)button);
    if (!e) return;
    CGEventSetIntegerValueField(e, kCGMouseEventClickState, clicks);
    CGEventSetIntegerValueField(e, kCGMouseEventDeltaX, (int64_t)dx);
    CGEventSetIntegerValueField(e, kCGMouseEventDeltaY, (int64_t)dy);
    post(e, flags);
}

void sm_wheel(int up, int right, uint64_t flags) { post(CGEventCreateScrollWheelEvent2(source(), kCGScrollEventUnitPixel, 2, up, -right, 0), flags); }

/* European keyboards have one key more, and with it two codes swap places. The
 * rest of the app knows only the other order. */
int sm_key_place(int code, int64_t keyboard) {
    bool swap = (code == kVK_ISO_Section || code == kVK_ANSI_Grave) && KBGetLayoutType((SInt16)keyboard) == kKeyboardISO;
    return swap ? kVK_ISO_Section + kVK_ANSI_Grave - code : code;
}

void sm_key(int code, int down, int again, uint64_t flags) {
    code = sm_key_place(code, CGEventSourceGetKeyboardType(source()));
    CGEventRef e = CGEventCreateKeyboardEvent(source(), (CGKeyCode)code, down != 0);
    if (e && again) CGEventSetIntegerValueField(e, kCGKeyboardEventAutorepeat, 1);
    post(e, flags);
}

/* Keys for sound and playback aren't keys to macOS, but messages. */
void sm_media(int key, int down) {
    @autoreleasepool {
        NSInteger state = down ? 0xa00 : 0xb00;
        NSEvent *e = [NSEvent otherEventWithType:NSEventTypeSystemDefined
                                        location:NSZeroPoint
                                   modifierFlags:(NSEventModifierFlags)state
                                       timestamp:0
                                    windowNumber:0
                                         context:nil
                                         subtype:8
                                           data1:key << 16 | state
                                           data2:-1];
        if (e.CGEvent) CGEventPost(kCGHIDEventTap, e.CGEvent);
    }
}

/* Caps Lock is a state of the keyboard driver's. Playing the key does nothing. */
enum { CAPS_LOCK = 1 };

static io_connect_t driver(void) {
    static io_connect_t c;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        io_service_t s = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching(kIOHIDSystemClass));
        if (s) {
            IOServiceOpen(s, mach_task_self(), kIOHIDParamConnectType, &c);
            IOObjectRelease(s);
        }
    });
    return c;
}

int sm_caps(void) {
    bool on = false;
    IOHIDGetModifierLockState(driver(), CAPS_LOCK, &on);
    return on;
}

void sm_caps_set(int on) { IOHIDSetModifierLockState(driver(), CAPS_LOCK, on != 0); }

double sm_double_click(void) { return NSEvent.doubleClickInterval; }
