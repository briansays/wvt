// The native macOS window (platform_window.h, docs/design/macos-native-plan.md,
// issue #135): Cocoa and NSOpenGL, no XQuartz. Compiled with ARC.
//
// wvt runs its own loop (main.cpp), so this file does not use [NSApp run] or
// imgui_impl_osx: pumpEvents() takes the events from the queue with a time
// limit, as the X11 and Win32 windows do. wake() posts an application event.
//
// Units: as the Win32 window, the window works in pixels. ImGui gets the size
// and the mouse in backing pixels (2 for each point on a Retina display), and
// main.cpp scales the UI with systemScale(). Thus the text is sharp, and the
// screenshots have the pixels that the user sees. When the window moves to a
// display with a different backing scale (a Retina display and an external
// display), the size in points stays and the size in pixels changes:
// displayScale() gives the new scale, and main.cpp scales the UI by the ratio.
//
// The Command key is sent as Ctrl (io.ConfigMacOSXBehaviors stays false), as
// the XQuartz build does (issues #72, #80): Command-C, -V, -G and Command-click
// work as in docs/MANUAL.md. The Control key is also Ctrl.
#define GL_SILENCE_DEPRECATION
// Apple marks the AppKit OpenGL calls (NSOpenGLContext) as deprecated since
// macOS 10.14; they still work. The plan has a Metal renderer for later.
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
#import <Carbon/Carbon.h>  // kVK_* virtual key codes
#import <Cocoa/Cocoa.h>
#import <OpenGL/gl.h>
#import <QuartzCore/QuartzCore.h>

#include <atomic>
#include <cfloat>
#include <chrono>
#include <cmath>
#include <string>
#include <vector>

#include "app/platform_gl.h"
#include "app/platform_window.h"
#include "app/sw_renderer.h"
#include "common/log.h"
#include "imgui_impl_opengl2.h"

// assets/wvt-icon.png (CMakeLists.txt): the Dock icon outside wvt.app.
extern const unsigned char g_embedded_icon_png[];
extern const size_t g_embedded_icon_png_size;

namespace {

// The files from Finder and the Dock. They can come before the window exists
// (during finishLaunching), so they are not in Impl.
std::vector<std::string> g_openRequests;

ImGuiKey mapKey(unsigned short k) {
    switch (k) {
        case kVK_ANSI_A: return ImGuiKey_A;
        case kVK_ANSI_B: return ImGuiKey_B;
        case kVK_ANSI_C: return ImGuiKey_C;
        case kVK_ANSI_D: return ImGuiKey_D;
        case kVK_ANSI_E: return ImGuiKey_E;
        case kVK_ANSI_F: return ImGuiKey_F;
        case kVK_ANSI_G: return ImGuiKey_G;
        case kVK_ANSI_H: return ImGuiKey_H;
        case kVK_ANSI_I: return ImGuiKey_I;
        case kVK_ANSI_J: return ImGuiKey_J;
        case kVK_ANSI_K: return ImGuiKey_K;
        case kVK_ANSI_L: return ImGuiKey_L;
        case kVK_ANSI_M: return ImGuiKey_M;
        case kVK_ANSI_N: return ImGuiKey_N;
        case kVK_ANSI_O: return ImGuiKey_O;
        case kVK_ANSI_P: return ImGuiKey_P;
        case kVK_ANSI_Q: return ImGuiKey_Q;
        case kVK_ANSI_R: return ImGuiKey_R;
        case kVK_ANSI_S: return ImGuiKey_S;
        case kVK_ANSI_T: return ImGuiKey_T;
        case kVK_ANSI_U: return ImGuiKey_U;
        case kVK_ANSI_V: return ImGuiKey_V;
        case kVK_ANSI_W: return ImGuiKey_W;
        case kVK_ANSI_X: return ImGuiKey_X;
        case kVK_ANSI_Y: return ImGuiKey_Y;
        case kVK_ANSI_Z: return ImGuiKey_Z;
        case kVK_ANSI_0: return ImGuiKey_0;
        case kVK_ANSI_1: return ImGuiKey_1;
        case kVK_ANSI_2: return ImGuiKey_2;
        case kVK_ANSI_3: return ImGuiKey_3;
        case kVK_ANSI_4: return ImGuiKey_4;
        case kVK_ANSI_5: return ImGuiKey_5;
        case kVK_ANSI_6: return ImGuiKey_6;
        case kVK_ANSI_7: return ImGuiKey_7;
        case kVK_ANSI_8: return ImGuiKey_8;
        case kVK_ANSI_9: return ImGuiKey_9;
        case kVK_ANSI_Keypad0: return ImGuiKey_Keypad0;
        case kVK_ANSI_Keypad1: return ImGuiKey_Keypad1;
        case kVK_ANSI_Keypad2: return ImGuiKey_Keypad2;
        case kVK_ANSI_Keypad3: return ImGuiKey_Keypad3;
        case kVK_ANSI_Keypad4: return ImGuiKey_Keypad4;
        case kVK_ANSI_Keypad5: return ImGuiKey_Keypad5;
        case kVK_ANSI_Keypad6: return ImGuiKey_Keypad6;
        case kVK_ANSI_Keypad7: return ImGuiKey_Keypad7;
        case kVK_ANSI_Keypad8: return ImGuiKey_Keypad8;
        case kVK_ANSI_Keypad9: return ImGuiKey_Keypad9;
        case kVK_ANSI_KeypadDecimal: return ImGuiKey_KeypadDecimal;
        case kVK_ANSI_KeypadPlus: return ImGuiKey_KeypadAdd;
        case kVK_ANSI_KeypadMinus: return ImGuiKey_KeypadSubtract;
        case kVK_ANSI_KeypadMultiply: return ImGuiKey_KeypadMultiply;
        case kVK_ANSI_KeypadDivide: return ImGuiKey_KeypadDivide;
        case kVK_ANSI_KeypadEnter: return ImGuiKey_KeypadEnter;
        case kVK_ANSI_KeypadEquals: return ImGuiKey_KeypadEqual;
        case kVK_F1: return ImGuiKey_F1;
        case kVK_F2: return ImGuiKey_F2;
        case kVK_F3: return ImGuiKey_F3;
        case kVK_F4: return ImGuiKey_F4;
        case kVK_F5: return ImGuiKey_F5;
        case kVK_F6: return ImGuiKey_F6;
        case kVK_F7: return ImGuiKey_F7;
        case kVK_F8: return ImGuiKey_F8;
        case kVK_F9: return ImGuiKey_F9;
        case kVK_F10: return ImGuiKey_F10;
        case kVK_F11: return ImGuiKey_F11;
        case kVK_F12: return ImGuiKey_F12;
        case kVK_Tab: return ImGuiKey_Tab;
        case kVK_LeftArrow: return ImGuiKey_LeftArrow;
        case kVK_RightArrow: return ImGuiKey_RightArrow;
        case kVK_UpArrow: return ImGuiKey_UpArrow;
        case kVK_DownArrow: return ImGuiKey_DownArrow;
        case kVK_PageUp: return ImGuiKey_PageUp;
        case kVK_PageDown: return ImGuiKey_PageDown;
        case kVK_Home: return ImGuiKey_Home;
        case kVK_End: return ImGuiKey_End;
        case kVK_Help: return ImGuiKey_Insert;  // the Insert key of a PC keyboard
        case kVK_ForwardDelete: return ImGuiKey_Delete;
        case kVK_Delete: return ImGuiKey_Backspace;
        case kVK_Space: return ImGuiKey_Space;
        case kVK_Return: return ImGuiKey_Enter;
        case kVK_Escape: return ImGuiKey_Escape;
        case kVK_ANSI_Quote: return ImGuiKey_Apostrophe;
        case kVK_ANSI_Comma: return ImGuiKey_Comma;
        case kVK_ANSI_Minus: return ImGuiKey_Minus;
        case kVK_ANSI_Period: return ImGuiKey_Period;
        case kVK_ANSI_Slash: return ImGuiKey_Slash;
        case kVK_ANSI_Semicolon: return ImGuiKey_Semicolon;
        case kVK_ANSI_Equal: return ImGuiKey_Equal;
        case kVK_ANSI_LeftBracket: return ImGuiKey_LeftBracket;
        case kVK_ANSI_Backslash: return ImGuiKey_Backslash;
        case kVK_ANSI_RightBracket: return ImGuiKey_RightBracket;
        case kVK_ANSI_Grave: return ImGuiKey_GraveAccent;
        case kVK_Shift: return ImGuiKey_LeftShift;
        case kVK_RightShift: return ImGuiKey_RightShift;
        case kVK_Control: return ImGuiKey_LeftCtrl;
        case kVK_RightControl: return ImGuiKey_RightCtrl;
        case kVK_Option: return ImGuiKey_LeftAlt;
        case kVK_RightOption: return ImGuiKey_RightAlt;
        case kVK_Command: return ImGuiKey_LeftSuper;
        case kVK_RightCommand: return ImGuiKey_RightSuper;
        default: return ImGuiKey_None;
    }
}

// The modifier flag of a modifier key, for flagsChanged: (down or up).
NSEventModifierFlags flagOfKey(unsigned short k) {
    switch (k) {
        case kVK_Shift: case kVK_RightShift: return NSEventModifierFlagShift;
        case kVK_Control: case kVK_RightControl: return NSEventModifierFlagControl;
        case kVK_Option: case kVK_RightOption: return NSEventModifierFlagOption;
        case kVK_Command: case kVK_RightCommand: return NSEventModifierFlagCommand;
        case kVK_CapsLock: return NSEventModifierFlagCapsLock;
        default: return 0;
    }
}

}  // namespace

// The content view: it gets the mouse and key events and gives them to ImGui.
@interface WvtView : NSView
@property(nonatomic, assign) NativeWindow::Impl* impl;
@end

// The window delegate, the application delegate and the menu target: close,
// quit, focus, size and scale, and the files from Finder.
@interface WvtWindowDelegate : NSObject <NSWindowDelegate, NSApplicationDelegate>
@property(nonatomic, assign) NativeWindow::Impl* impl;
- (void)requestQuit:(id)sender;
@end

struct NativeWindow::Impl {
    NSWindow* window = nil;
    WvtView* view = nil;
    WvtWindowDelegate* delegate = nil;
    NSOpenGLContext* glc = nil;
    bool gl = false;
    bool closeRequested = false;
    int w = 0, h = 0;      // pixels
    double scale = 1;      // backing pixels for each point
    // The last frame, for readFrame(): it draws the frame again into the back buffer.
    ImDrawData* lastDraw = nullptr;
    ImVec4 lastClear;
    SwRenderer sw;
    SwTexture fontTex;
    std::atomic<bool> wakePending{false};
    std::chrono::steady_clock::time_point last = std::chrono::steady_clock::now();
    std::string clipIn;
    ImGuiMouseCursor cursor = ImGuiMouseCursor_COUNT;

    void updateSize() {
        const NSRect b = [view bounds];
        scale = window.backingScaleFactor > 0 ? window.backingScaleFactor : 1;
        const int nw = std::max(1, (int)std::lround(b.size.width * scale));
        const int nh = std::max(1, (int)std::lround(b.size.height * scale));
        if (nw == w && nh == h) return;
        w = nw;
        h = nh;
        if (gl) [glc update];
        else sw.resize(w, h);
    }

    void mods(NSEventModifierFlags f) {
        ImGuiIO& io = ImGui::GetIO();
        io.AddKeyEvent(ImGuiMod_Ctrl, (f & (NSEventModifierFlagControl | NSEventModifierFlagCommand)) != 0);
        io.AddKeyEvent(ImGuiMod_Shift, (f & NSEventModifierFlagShift) != 0);
        io.AddKeyEvent(ImGuiMod_Alt, (f & NSEventModifierFlagOption) != 0);
        io.AddKeyEvent(ImGuiMod_Super, false);  // Command is Ctrl
    }

    void mousePos(NSEvent* e) {
        const NSPoint p = [view convertPoint:[e locationInWindow] fromView:nil];  // flipped view: y down
        ImGui::GetIO().AddMousePosEvent((float)(p.x * scale), (float)(p.y * scale));
    }

    void mouseButton(NSEvent* e, bool down) {
        int b = -1;
        switch ([e buttonNumber]) {
            case 0: b = 0; break;
            case 1: b = 1; break;
            case 2: b = 2; break;
            default: if ([e buttonNumber] < ImGuiMouseButton_COUNT) b = (int)[e buttonNumber]; break;
        }
        if (b < 0) return;
        mods([e modifierFlags]);
        mousePos(e);
        ImGui::GetIO().AddMouseButtonEvent(b, down);
    }

    void key(NSEvent* e, bool down) {
        mods([e modifierFlags]);
        const ImGuiKey k = mapKey([e keyCode]);
        if (k != ImGuiKey_None) ImGui::GetIO().AddKeyEvent(k, down);
    }

    void flagsChanged(NSEvent* e) {
        const NSEventModifierFlags f = [e modifierFlags];
        mods(f);
        const ImGuiKey k = mapKey([e keyCode]);
        const NSEventModifierFlags flag = flagOfKey([e keyCode]);
        if (k != ImGuiKey_None && flag) ImGui::GetIO().AddKeyEvent(k, (f & flag) != 0);
    }

    void text(NSString* s) {
        ImGuiIO& io = ImGui::GetIO();
        for (NSUInteger i = 0; i < [s length]; ++i) {
            const unichar c = [s characterAtIndex:i];
            // Controls and the function keys (U+F700 to U+F8FF in AppKit) are not text.
            if (c < 32 || c == 127 || (c >= 0xF700 && c <= 0xF8FF)) continue;
            io.AddInputCharacterUTF16(c);
        }
    }

    void updateCursor() {
        ImGuiIO& io = ImGui::GetIO();
        const ImGuiMouseCursor c = io.MouseDrawCursor ? ImGuiMouseCursor_None : ImGui::GetMouseCursor();
        if (c == cursor) return;
        cursor = c;
        if (c == ImGuiMouseCursor_None) {
            [NSCursor hide];
            return;
        }
        [NSCursor unhide];
        NSCursor* n = [NSCursor arrowCursor];
        switch (c) {
            case ImGuiMouseCursor_TextInput: n = [NSCursor IBeamCursor]; break;
            case ImGuiMouseCursor_ResizeAll: n = [NSCursor closedHandCursor]; break;
            case ImGuiMouseCursor_ResizeEW: n = [NSCursor resizeLeftRightCursor]; break;
            case ImGuiMouseCursor_ResizeNS: n = [NSCursor resizeUpDownCursor]; break;
            case ImGuiMouseCursor_Hand: n = [NSCursor pointingHandCursor]; break;
            case ImGuiMouseCursor_NotAllowed: n = [NSCursor operationNotAllowedCursor]; break;
            default: break;
        }
        [n set];
    }

    // The software renderer's frame as the layer contents.
    void presentSoftware() {
        const size_t bytes = (size_t)w * h * 4;
        CFDataRef data = CFDataCreate(nullptr, (const UInt8*)sw.pixels(), (CFIndex)bytes);
        CGDataProviderRef prov = CGDataProviderCreateWithCFData(data);
        CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
        // Bytes R, G, B, A in memory (SwRenderer: R in the low byte of a little-endian word).
        CGImageRef img = CGImageCreate(w, h, 8, 32, (size_t)w * 4, cs,
                                       (CGBitmapInfo)kCGImageAlphaNoneSkipLast, prov, nullptr, false,
                                       kCGRenderingIntentDefault);
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        view.layer.contents = (__bridge id)img;
        [CATransaction commit];
        CGImageRelease(img);
        CGColorSpaceRelease(cs);
        CGDataProviderRelease(prov);
        CFRelease(data);
    }
};

@implementation WvtView {
    NSTrackingArea* _tracking;
}
- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent*)e { return YES; }
- (void)updateTrackingAreas {
    if (_tracking) [self removeTrackingArea:_tracking];
    _tracking = [[NSTrackingArea alloc]
        initWithRect:[self bounds]
             options:NSTrackingMouseEnteredAndExited | NSTrackingMouseMoved | NSTrackingActiveInKeyWindow |
                     NSTrackingInVisibleRect
               owner:self
            userInfo:nil];
    [self addTrackingArea:_tracking];
    [super updateTrackingAreas];
}
- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    if (self.impl) self.impl->updateSize();
}
- (void)mouseMoved:(NSEvent*)e { self.impl->mods([e modifierFlags]); self.impl->mousePos(e); }
- (void)mouseDragged:(NSEvent*)e { self.impl->mousePos(e); }
- (void)rightMouseDragged:(NSEvent*)e { self.impl->mousePos(e); }
- (void)otherMouseDragged:(NSEvent*)e { self.impl->mousePos(e); }
- (void)mouseExited:(NSEvent*)e {
    if (![NSEvent pressedMouseButtons]) ImGui::GetIO().AddMousePosEvent(-FLT_MAX, -FLT_MAX);
}
- (void)mouseDown:(NSEvent*)e { self.impl->mouseButton(e, true); }
- (void)mouseUp:(NSEvent*)e { self.impl->mouseButton(e, false); }
- (void)rightMouseDown:(NSEvent*)e { self.impl->mouseButton(e, true); }
- (void)rightMouseUp:(NSEvent*)e { self.impl->mouseButton(e, false); }
- (void)otherMouseDown:(NSEvent*)e { self.impl->mouseButton(e, true); }
- (void)otherMouseUp:(NSEvent*)e { self.impl->mouseButton(e, false); }
- (void)scrollWheel:(NSEvent*)e {
    double dx = [e scrollingDeltaX], dy = [e scrollingDeltaY];
    // Trackpads give points; ImGui wants about one unit for each wheel step.
    if ([e hasPreciseScrollingDeltas]) {
        dx *= 0.1;
        dy *= 0.1;
    }
    if (dx == 0 && dy == 0) return;
    self.impl->mods([e modifierFlags]);
    ImGui::GetIO().AddMouseWheelEvent((float)dx, (float)dy);
}
- (void)keyDown:(NSEvent*)e {
    self.impl->key(e, true);
    // Text only without Command or Control: those are shortcuts (as on X11).
    if (!([e modifierFlags] & (NSEventModifierFlagCommand | NSEventModifierFlagControl)))
        [self interpretKeyEvents:@[ e ]];
}
- (void)keyUp:(NSEvent*)e { self.impl->key(e, false); }
- (void)flagsChanged:(NSEvent*)e { self.impl->flagsChanged(e); }
// From interpretKeyEvents: (NSResponder).
- (void)insertText:(id)s {
    NSString* str = [s isKindOfClass:[NSAttributedString class]] ? [s string] : s;
    self.impl->text(str);
}
- (void)doCommandBySelector:(SEL)sel {
    // The keys (arrows, Return, Delete) already went to ImGui as key events: no beep.
}
@end

@implementation WvtWindowDelegate
- (BOOL)windowShouldClose:(NSWindow*)w {
    self.impl->closeRequested = true;  // main.cpp then quits, as for the X11 close button
    return NO;
}
- (void)requestQuit:(id)sender {
    if (self.impl) self.impl->closeRequested = true;
}
// Quit from the Dock menu, or a logout: wvt stops through its own loop, as for
// the close button, so it ends a recording and writes its files.
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication*)app {
    if (!self.impl) return NSTerminateNow;
    self.impl->closeRequested = true;
    return NSTerminateCancel;
}
// Finder's Open With, a double-click on a file type of Info.plist, or a drop on
// the Dock icon. wvt opens the last one (one file view).
- (void)application:(NSApplication*)app openURLs:(NSArray<NSURL*>*)urls {
    for (NSURL* u in urls)
        if ([u isFileURL] && [u fileSystemRepresentation]) g_openRequests.emplace_back([u fileSystemRepresentation]);
}
- (void)windowDidResize:(NSNotification*)n { self.impl->updateSize(); }
- (void)windowDidChangeBackingProperties:(NSNotification*)n { self.impl->updateSize(); }
- (void)windowDidBecomeKey:(NSNotification*)n { ImGui::GetIO().AddFocusEvent(true); }
- (void)windowDidResignKey:(NSNotification*)n {
    ImGui::GetIO().AddFocusEvent(false);  // ImGui then lets go of all the keys and buttons
}
@end

namespace {

// The menu bar: only the application menu. wvt keeps its own ImGui menus.
void makeMenu(WvtWindowDelegate* target) {
    NSMenu* bar = [[NSMenu alloc] init];
    NSMenuItem* appItem = [[NSMenuItem alloc] init];
    [bar addItem:appItem];
    NSMenu* m = [[NSMenu alloc] init];
    [m addItemWithTitle:@"Hide wvt" action:@selector(hide:) keyEquivalent:@"h"];
    NSMenuItem* others = [m addItemWithTitle:@"Hide Others" action:@selector(hideOtherApplications:)
                               keyEquivalent:@"h"];
    [others setKeyEquivalentModifierMask:NSEventModifierFlagCommand | NSEventModifierFlagOption];
    [m addItemWithTitle:@"Show All" action:@selector(unhideAllApplications:) keyEquivalent:@""];
    [m addItem:[NSMenuItem separatorItem]];
    NSMenuItem* quit = [m addItemWithTitle:@"Quit wvt" action:@selector(requestQuit:) keyEquivalent:@"q"];
    [quit setTarget:target];
    [appItem setSubmenu:m];
    [NSApp setMainMenu:bar];
}

}  // namespace

NativeWindow::NativeWindow() : d(new Impl) {}

NativeWindow::~NativeWindow() {
    if (!d->window) return;
    if (d->gl) {
        [d->glc makeCurrentContext];
        ImGui_ImplOpenGL2_Shutdown();
        [NSOpenGLContext clearCurrentContext];
        [d->glc clearDrawable];
    }
    d->view.impl = nullptr;
    d->delegate.impl = nullptr;  // a Quit after this ends the process (NSTerminateNow)
    [d->window setDelegate:nil];
    [d->window close];
}

float NativeWindow::systemScale() {
    @autoreleasepool {
        NSScreen* s = [NSScreen mainScreen];
        return s ? (float)[s backingScaleFactor] : 1.f;
    }
}

bool NativeWindow::create(const char* title, int w, int h, bool forceSoftware, std::string& err) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        // A normal app: a Dock icon, the menu bar, Command-Tab.
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        if (![NSApp mainMenu]) {
            d->delegate = [[WvtWindowDelegate alloc] init];
            makeMenu(d->delegate);
        }
        if (!d->delegate) d->delegate = [[WvtWindowDelegate alloc] init];
        d->delegate.impl = d.get();
        [NSApp setDelegate:d->delegate];
        // Outside wvt.app (build/wvt), macOS has no icon file: use the embedded one.
        if (![[NSBundle mainBundle] objectForInfoDictionaryKey:@"CFBundleIconFile"]) {
            NSData* png = [NSData dataWithBytes:g_embedded_icon_png length:g_embedded_icon_png_size];
            if (NSImage* icon = [[NSImage alloc] initWithData:png]) [NSApp setApplicationIconImage:icon];
        }
        [NSApp finishLaunching];

        NSScreen* screen = [NSScreen mainScreen];
        if (!screen) {
            err = "no display: macOS gives no screen (use --headless for a screenshot without a display)";
            return false;
        }
        // w and h are pixels (main.cpp already scaled them): the window in points.
        const double s = [screen backingScaleFactor] > 0 ? [screen backingScaleFactor] : 1;
        NSRect frame = NSMakeRect(0, 0, w / s, h / s);
        const NSRect vis = [screen visibleFrame];
        frame.size.width = std::min(frame.size.width, vis.size.width);
        frame.size.height = std::min(frame.size.height, vis.size.height - 28);  // the title bar
        d->window = [[NSWindow alloc]
            initWithContentRect:frame
                      styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable
                        backing:NSBackingStoreBuffered
                          defer:NO];
        [d->window setReleasedWhenClosed:NO];
        [d->window setDelegate:d->delegate];
        [d->window setAcceptsMouseMovedEvents:YES];
        [d->window setRestorable:NO];
        [d->window setCollectionBehavior:NSWindowCollectionBehaviorFullScreenPrimary];
        d->view = [[WvtView alloc] initWithFrame:frame];
        d->view.impl = d.get();
        [d->view setWantsLayer:YES];
        [d->view setWantsBestResolutionOpenGLSurface:YES];
        [d->window setContentView:d->view];
        [d->window makeFirstResponder:d->view];
        setTitle(title);
        [d->window center];

        if (!forceSoftware) {
            NSOpenGLPixelFormatAttribute attrs[] = {NSOpenGLPFAOpenGLProfile, NSOpenGLProfileVersionLegacy,
                                                    NSOpenGLPFADoubleBuffer, NSOpenGLPFAColorSize, 24,
                                                    NSOpenGLPFAAlphaSize, 8, NSOpenGLPFAAccelerated, 0};
            NSOpenGLPixelFormat* pf = [[NSOpenGLPixelFormat alloc] initWithAttributes:attrs];
            if (pf) d->glc = [[NSOpenGLContext alloc] initWithFormat:pf shareContext:nil];
            if (d->glc) {
                [d->window makeKeyAndOrderFront:nil];  // the view needs a window on screen
                [d->glc setView:d->view];
                [d->glc makeCurrentContext];
                GLint zero = 0;  // pumpEvents() sets the frame rate, not the display
                [d->glc setValues:&zero forParameter:NSOpenGLContextParameterSwapInterval];
                d->gl = true;
            } else {
                LOG_WARN("cocoa", "no OpenGL context: the software renderer draws the window");
            }
        }
        if (!d->gl) {
            d->view.layer.contentsGravity = kCAGravityResize;
            d->view.layer.magnificationFilter = kCAFilterNearest;
        }
        [d->window makeKeyAndOrderFront:nil];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        // A start from the Terminal: bring the window in front of the Terminal.
        [NSApp activateIgnoringOtherApps:YES];
#pragma clang diagnostic pop
        d->updateSize();

        ImGuiIO& io = ImGui::GetIO();
        io.BackendPlatformName = "wvt_cocoa";
        // ImGui turns this on for every __APPLE__ build and then swaps Ctrl and
        // Super. This backend sends Command as Ctrl itself (issue #72).
        io.ConfigMacOSXBehaviors = false;
        io.BackendFlags |= ImGuiBackendFlags_HasMouseCursors;
        ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
        pio.Platform_ClipboardUserData = d.get();
        pio.Platform_GetClipboardTextFn = [](ImGuiContext*) -> const char* {
            auto* self = (Impl*)ImGui::GetPlatformIO().Platform_ClipboardUserData;
            @autoreleasepool {
                NSString* s = [[NSPasteboard generalPasteboard] stringForType:NSPasteboardTypeString];
                self->clipIn = s ? [s UTF8String] : "";
            }
            return self->clipIn.c_str();
        };
        pio.Platform_SetClipboardTextFn = [](ImGuiContext*, const char* text) {
            @autoreleasepool {
                NSPasteboard* pb = [NSPasteboard generalPasteboard];
                [pb clearContents];
                [pb setString:[NSString stringWithUTF8String:text ? text : ""] forType:NSPasteboardTypeString];
            }
        };
        if (d->gl) ImGui_ImplOpenGL2_Init();
        else io.BackendRendererName = "wvt_software";
        rebuildFonts();
    }
    return true;
}

void NativeWindow::setTitle(const std::string& title) {
    if (!d->window) return;
    @autoreleasepool {
        NSString* t = [NSString stringWithUTF8String:title.c_str()];
        [d->window setTitle:t ? t : @"wvt"];
    }
}

void NativeWindow::rebuildFonts() {
    ImGuiIO& io = ImGui::GetIO();
    if (d->gl) {
        [d->glc makeCurrentContext];
        ImGui_ImplOpenGL2_DestroyFontsTexture();
        ImGui_ImplOpenGL2_CreateFontsTexture();
        return;
    }
    unsigned char* px;
    int w, h;
    io.Fonts->GetTexDataAsRGBA32(&px, &w, &h);
    d->fontTex.w = w;
    d->fontTex.h = h;
    d->fontTex.px.assign((const uint32_t*)px, (const uint32_t*)px + (size_t)w * h);
    io.Fonts->SetTexID((ImTextureID)(intptr_t)&d->fontTex);
}

bool NativeWindow::pumpEvents(double timeoutSec) {
    @autoreleasepool {
        NSDate* until = timeoutSec > 0 ? [NSDate dateWithTimeIntervalSinceNow:timeoutSec] : [NSDate distantPast];
        for (;;) {
            NSEvent* e = [NSApp nextEventMatchingMask:NSEventMaskAny
                                            untilDate:until
                                               inMode:NSDefaultRunLoopMode
                                              dequeue:YES];
            if (!e) break;
            until = [NSDate distantPast];  // then only the events that are already in the queue
            if ([e type] == NSEventTypeApplicationDefined) {
                d->wakePending = false;
                continue;
            }
            // AppKit does not send a key release to the view while Command is
            // down: give it to the view directly.
            if ([e type] == NSEventTypeKeyUp && [e window] == d->window) {
                [d->view keyUp:e];
                continue;
            }
            [NSApp sendEvent:e];
        }
        [NSApp updateWindows];
    }
    return !d->closeRequested;
}

void NativeWindow::wake() {
    if (d->wakePending.exchange(true)) return;  // one in the queue is enough
    @autoreleasepool {
        NSEvent* e = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                        location:NSZeroPoint
                                   modifierFlags:0
                                       timestamp:0
                                    windowNumber:0
                                         context:nil
                                         subtype:0
                                           data1:0
                                           data2:0];
        [NSApp postEvent:e atStart:NO];  // safe from any thread
    }
}

void NativeWindow::newFrame() {
    d->updateSize();
    ImGuiIO& io = ImGui::GetIO();
    io.DisplaySize = ImVec2((float)d->w, (float)d->h);
    io.DisplayFramebufferScale = ImVec2(1, 1);
    auto now = std::chrono::steady_clock::now();
    float dt = std::chrono::duration<float>(now - d->last).count();
    io.DeltaTime = dt > 0 ? dt : 1.f / 60.f;
    d->last = now;
    d->lastDraw = nullptr;
    d->updateCursor();
    if (d->gl) ImGui_ImplOpenGL2_NewFrame();
}

void NativeWindow::render(ImDrawData* dd, const ImVec4& c) {
    if (d->gl) {
        [d->glc makeCurrentContext];
        platform::glDrawFrame(d->w, d->h, dd, c);
        [d->glc flushBuffer];
        d->lastDraw = dd;
        d->lastClear = c;
        return;
    }
    uint32_t cc = (uint32_t)(c.x * 255) | ((uint32_t)(c.y * 255) << 8) | ((uint32_t)(c.z * 255) << 16) | 0xff000000u;
    d->sw.clear(cc);
    d->sw.render(dd);
    d->presentSoftware();
}

ImTextureID NativeWindow::createTexture(int w, int h, const uint32_t* rgba) {
    return d->gl ? platform::glCreateTexture(w, h, rgba) : platform::swCreateTexture(w, h, rgba);
}

void NativeWindow::updateTexture(ImTextureID& id, int w, int h, const uint32_t* rgba) {
    if (!id) {
        id = createTexture(w, h, rgba);
        return;
    }
    if (d->gl) platform::glUpdateTexture(id, w, h, rgba);
    else platform::swUpdateTexture(id, w, h, rgba);
}

void NativeWindow::destroyTexture(ImTextureID id) {
    if (!id) return;
    if (d->gl) platform::glDestroyTexture(id);
    else platform::swDestroyTexture(id);
}

bool NativeWindow::usingGL() const { return d->gl; }
const char* NativeWindow::rendererName() const { return d->gl ? "NSOpenGL" : "software"; }
int NativeWindow::width() const { return d->w; }
int NativeWindow::height() const { return d->h; }
float NativeWindow::displayScale() const { return d->window ? (float)d->scale : 0.f; }

std::vector<std::string> NativeWindow::takeOpenRequests() {
    std::vector<std::string> out;
    out.swap(g_openRequests);
    // One file view: only the last file matters.
    if (out.size() > 1) out.erase(out.begin(), out.end() - 1);
    return out;
}

void NativeWindow::readFrame(int& w, int& h, std::vector<uint8_t>& rgb) {
    w = d->w;
    h = d->h;
    if (d->gl) platform::glReadFrame(d->w, d->h, d->lastDraw, d->lastClear, rgb);
    else platform::swReadFrame(d->sw, d->w, d->h, rgb);
}
