/* Small things from macOS: names, the clipboard, staying awake, permissions. */
#import <IOKit/pwr_mgt/IOPMLib.h>
#import <SystemConfiguration/SystemConfiguration.h>
#include "mac.h"

static void copy(NSString *s, char *out, size_t n) {
    if (![s getCString:out maxLength:n encoding:NSUTF8StringEncoding]) out[0] = 0;
}

void sm_say(char *err, size_t errlen, NSString *why, long code) {
    @autoreleasepool {
        copy(code ? [NSString stringWithFormat:@"%@ (%ld)", why, code] : why, err, errlen);
    }
}

void sm_computer_name(char *out, size_t n) {
    @autoreleasepool {
        copy(CFBridgingRelease(SCDynamicStoreCopyComputerName(NULL, NULL)), out, n);
    }
}

void sm_clipboard(char *out, size_t n) {
    @autoreleasepool {
        copy([NSPasteboard.generalPasteboard stringForType:NSPasteboardTypeString], out, n);
    }
}

void sm_open(const char *what) {
    @autoreleasepool {
        NSString *s = @(what);
        NSURL *u = [s hasPrefix:@"/"] ? [NSURL fileURLWithPath:s] : [NSURL URLWithString:s];
        if (u) [NSWorkspace.sharedWorkspace openURL:u];
    }
}

void sm_alert(const char *title, const char *text) {
    @autoreleasepool {
        [NSApp activateIgnoringOtherApps:YES];
        NSAlert *a = [NSAlert new];
        a.messageText = @(title);
        a.informativeText = @(text);
        [a runModal];
    }
}

void *sm_awake(void) {
    @autoreleasepool {
        IOPMAssertionID used = kIOPMNullAssertionID;
        IOPMAssertionDeclareUserActivity(CFSTR("Showing another computer's screen"), kIOPMUserActiveLocal, &used);
        // Also asks for full speed, which matters for sending frames in time.
        NSActivityOptions o = NSActivityUserInitiated | NSActivityLatencyCritical | NSActivityIdleDisplaySleepDisabled;
        return (void *)CFBridgingRetain([NSProcessInfo.processInfo beginActivityWithOptions:o reason:@"Showing another computer's screen"]);
    }
}

void sm_awake_end(void *a) {
    @autoreleasepool {
        if (a) [NSProcessInfo.processInfo endActivity:CFBridgingRelease(a)];
    }
}

int sm_allowed(int what) { return what == 0 ? CGPreflightScreenCaptureAccess() : AXIsProcessTrusted(); }

void sm_ask(int what) {
    @autoreleasepool {
        // Asking is what puts us on the list in the settings. The system shows
        // its own question only the first time, so open the right page as well.
        if (what == 0) {
            CGRequestScreenCaptureAccess();
        } else {
            NSDictionary *o = @{(__bridge id)kAXTrustedCheckOptionPrompt : @YES};
            AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)o);
        }
        sm_open(what == 0 ? "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
                          : "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
    }
}
