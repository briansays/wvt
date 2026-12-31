// pane_check on macOS. The events go to the queue of this program only, and the
// pointer that the backend sees is a fake one: the pointer of the user does not
// move. The program does not take the focus, and does not need it.
#import <Cocoa/Cocoa.h>
#import <objc/runtime.h>

#include "pane_check_os.h"

static NSPoint g_mouse;
static NSInteger g_under = 0;  // the window with the fake pointer

@interface NSEvent (WvtCheck)
+ (NSPoint)wvtMouse;
@end
@implementation NSEvent (WvtCheck)
+ (NSPoint)wvtMouse { return g_mouse; }
@end
@interface NSWindow (WvtCheck)
+ (NSInteger)wvtUnder:(NSPoint)p below:(NSInteger)n;
- (BOOL)wvtIsKey;
@end
@implementation NSWindow (WvtCheck)
+ (NSInteger)wvtUnder:(NSPoint)p below:(NSInteger)n { return g_under; }
- (BOOL)wvtIsKey { return [[self title] isEqualToString:@(kMainTitle)]; }
@end
@interface NSApplication (WvtCheck)
- (void)wvtActivate:(BOOL)f;
@end
@implementation NSApplication (WvtCheck)
- (void)wvtActivate:(BOOL)f {}
@end

static NSWindow* win(OsWindow w) { return (__bridge NSWindow*)(void*)w; }
static double top() { return NSMaxY([[NSScreen screens][0] frame]); }
static double scale() {
    const OsWindow m = osFind(kMainTitle);
    return m ? [win(m) backingScaleFactor] : 1;
}

bool osStart() {
    [NSApplication sharedApplication];
    if (![[NSScreen screens] count]) return false;
    method_exchangeImplementations(class_getClassMethod([NSEvent class], @selector(mouseLocation)),
                                   class_getClassMethod([NSEvent class], @selector(wvtMouse)));
    method_exchangeImplementations(
        class_getClassMethod([NSWindow class], @selector(windowNumberAtPoint:belowWindowWithWindowNumber:)),
        class_getClassMethod([NSWindow class], @selector(wvtUnder:below:)));
    method_exchangeImplementations(class_getInstanceMethod([NSWindow class], @selector(isKeyWindow)),
                                   class_getInstanceMethod([NSWindow class], @selector(wvtIsKey)));
    method_exchangeImplementations(class_getInstanceMethod([NSApplication class], @selector(activateIgnoringOtherApps:)),
                                   class_getInstanceMethod([NSApplication class], @selector(wvtActivate:)));
    return true;
}
void osEnd() {}

OsWindow osFind(const char* title) {
    for (NSWindow* w in [NSApp windows])
        if ([w isVisible] && [[w title] isEqualToString:@(title)]) return (OsWindow)(__bridge void*)w;
    return 0;
}

bool osHasTitleBar(OsWindow w) {
    const NSWindowStyleMask want = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable;
    return ([win(w) styleMask] & want) == want;
}

OsRect osContents(OsWindow w) {
    const NSRect c = [win(w) contentRectForFrameRect:[win(w) frame]];
    const double s = scale();
    return {NSMinX(c) * s, (top() - NSMaxY(c)) * s, c.size.width * s, c.size.height * s};
}

void osMouse(OsWindow w, OsMouse what, double x, double y) {
    g_mouse = NSMakePoint(x / scale(), top() - y / scale());
    g_under = [win(w) windowNumber];
    const NSEventType type = what == OsMouse::Move   ? NSEventTypeMouseMoved
                             : what == OsMouse::Down ? NSEventTypeLeftMouseDown
                                                     : NSEventTypeLeftMouseUp;
    [NSApp postEvent:[NSEvent mouseEventWithType:type
                                        location:[win(w) convertPointFromScreen:g_mouse]
                                   modifierFlags:0
                                       timestamp:[[NSProcessInfo processInfo] systemUptime]
                                    windowNumber:[win(w) windowNumber]
                                         context:nil
                                     eventNumber:0
                                      clickCount:1
                                        pressure:1]
             atStart:NO];
}

void osMoveBy(OsWindow w, double dx, double dy) {
    const NSPoint o = [win(w) frame].origin;
    [win(w) setFrameOrigin:NSMakePoint(o.x + dx / scale(), o.y - dy / scale())];
}

void osResize(OsWindow w, double width, double height) {
    [win(w) setContentSize:NSMakeSize(width / scale(), height / scale())];
}

void osClose(OsWindow w) { [win(w) performClose:nil]; }

int osPopups(OsWindow a, OsWindow b) {
    int n = 0;
    for (NSWindow* w in [NSApp windows]) n += [w isVisible] && w != win(a) && w != win(b) && ![w canBecomeKeyWindow];
    return n;
}
