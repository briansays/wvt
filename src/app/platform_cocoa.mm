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
// Tool panes (issue #190): each pane is a native window, a viewport of ImGui.
// ImGui then has one coordinate space for all the windows: from the top left
// corner of the first display, down, in points times the scale of the MAIN
// window. A pane on a display with another scale has a framebuffer with the
// pixels of that display, and ImGui's picture is scaled to it. Thus the text
// has the same size on each display.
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
#include "imgui_internal.h"  // the flags of the ImGui window of a viewport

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
@property(nonatomic, assign) ImGuiViewport* viewport;  // of a pane; null: the main window
@end

@interface WvtPaneDelegate : NSObject <NSWindowDelegate>
@property(nonatomic, assign) ImGuiViewport* viewport;
@end

namespace {
// The native window of a tool pane, or of a menu, a list or a tooltip that does
// not fit in its window. ImGuiViewport::PlatformUserData.
struct Pane {
    NSWindow* window = nil;
    WvtView* view = nil;
    WvtPaneDelegate* delegate = nil;
    NSOpenGLContext* glc = nil;
    bool attached = false;  // glc has the view (it needs a window on the screen)
    int fbw = 0, fbh = 0;   // pixels
    SwRenderer sw;
    int sww = 0, swh = 0;
    bool decorated = false;
};
}  // namespace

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
    bool panes = false;  // each pane has a native window

    // The coordinates of ImGui with pane windows, from a point on the screen
    // (AppKit: from the bottom of the first display, up).
    static double screenTop() {
        NSArray<NSScreen*>* all = [NSScreen screens];
        return [all count] ? NSMaxY([all[0] frame]) : 0;
    }
    ImVec2 toGlobal(NSPoint p) const { return ImVec2((float)(p.x * scale), (float)((screenTop() - p.y) * scale)); }
    // The top left corner and the size of the contents of a window.
    ImVec2 contentPos(NSWindow* win) const {
        const NSRect c = [win contentRectForFrameRect:[win frame]];
        const ImVec2 p = toGlobal(NSMakePoint(NSMinX(c), NSMaxY(c)));
        return ImVec2(std::round(p.x), std::round(p.y));
    }
    ImVec2 contentSize(NSWindow* win) const {
        const NSRect c = [win contentRectForFrameRect:[win frame]];
        return ImVec2((float)std::lround(c.size.width * scale), (float)std::lround(c.size.height * scale));
    }

    // The view of wvt under the pointer; nil: another program or a title bar is there.
    static WvtView* viewUnderPointer() {
        const NSPoint m = [NSEvent mouseLocation];
        const NSInteger n = [NSWindow windowNumberAtPoint:m belowWindowWithWindowNumber:0];
        NSWindow* win = n > 0 ? [NSApp windowWithWindowNumber:n] : nil;
        NSView* v = [win contentView];
        if (![v isKindOfClass:[WvtView class]]) return nil;
        return NSPointInRect(m, [win contentRectForFrameRect:[win frame]]) ? (WvtView*)v : nil;
    }

    void updateMonitors() {
        ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
        pio.Monitors.resize(0);
        for (NSScreen* s in [NSScreen screens]) {
            const NSRect f = [s frame], v = [s visibleFrame];
            ImGuiPlatformMonitor m;
            m.MainPos = toGlobal(NSMakePoint(NSMinX(f), NSMaxY(f)));
            m.MainSize = ImVec2((float)(f.size.width * scale), (float)(f.size.height * scale));
            m.WorkPos = toGlobal(NSMakePoint(NSMinX(v), NSMaxY(v)));
            m.WorkSize = ImVec2((float)(v.size.width * scale), (float)(v.size.height * scale));
            m.DpiScale = 1.f;  // the scale of a pane is in its framebuffer
            pio.Monitors.push_back(m);
        }
    }

    // Before each frame: where the user or macOS put the windows, and the one
    // with the pointer.
    void updatePanes() {
        updateMonitors();
        bool key = [window isKeyWindow];
        ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
        for (ImGuiViewport* vp : pio.Viewports) {
            auto* p = (Pane*)vp->PlatformUserData;
            if (!p) continue;
            key = key || [p->window isKeyWindow];
            // One pixel is a rounding of macOS, not a move.
            const ImVec2 at = contentPos(p->window), size = contentSize(p->window);
            if (std::fabs(at.x - vp->Pos.x) > 1.01f || std::fabs(at.y - vp->Pos.y) > 1.01f) vp->PlatformRequestMove = true;
            if (std::fabs(size.x - vp->Size.x) > 1.01f || std::fabs(size.y - vp->Size.y) > 1.01f)
                vp->PlatformRequestResize = true;
        }
        ImGuiIO& io = ImGui::GetIO();
        // Not from the window notifications: from one window of wvt to another, wvt keeps the focus.
        io.AddFocusEvent(key);
        WvtView* v = viewUnderPointer();
        io.AddMouseViewportEvent(!v ? 0 : v.viewport ? v.viewport->ID : ImGui::GetMainViewport()->ID);
    }

    // The size of a pane in the pixels of its display.
    void updatePaneSize(Pane* p) {
        const NSRect b = [p->view bounds];
        const double s = p->window.backingScaleFactor > 0 ? p->window.backingScaleFactor : 1;
        const int nw = std::max(1, (int)std::lround(b.size.width * s));
        const int nh = std::max(1, (int)std::lround(b.size.height * s));
        if (nw == p->fbw && nh == p->fbh) return;
        p->fbw = nw;
        p->fbh = nh;
        if (p->attached) [p->glc update];
    }

    void createPane(ImGuiViewport* vp);
    void destroyPane(ImGuiViewport* vp);
    void showPane(ImGuiViewport* vp);
    bool preparePaneGL(ImGuiViewport* vp);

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
        if (panes) {
            const NSPoint at = [e locationInWindow];
            const ImVec2 g = toGlobal([e window] ? [[e window] convertPointToScreen:at] : at);
            ImGui::GetIO().AddMousePosEvent(g.x, g.y);
            return;
        }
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
    static void presentSoftware(const SwRenderer& sw, int w, int h, NSView* view) {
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
             options:NSTrackingMouseEnteredAndExited | NSTrackingMouseMoved | NSTrackingActiveInActiveApp |
                     NSTrackingInVisibleRect
               owner:self
            userInfo:nil];
    [self addTrackingArea:_tracking];
    [super updateTrackingAreas];
}
- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    if (self.impl && !self.viewport) self.impl->updateSize();
}
- (void)mouseMoved:(NSEvent*)e { self.impl->mods([e modifierFlags]); self.impl->mousePos(e); }
- (void)mouseDragged:(NSEvent*)e { self.impl->mousePos(e); }
- (void)rightMouseDragged:(NSEvent*)e { self.impl->mousePos(e); }
- (void)otherMouseDragged:(NSEvent*)e { self.impl->mousePos(e); }
- (void)mouseEntered:(NSEvent*)e {
    // AppKit can set its own cursor on the way in: set the cursor of ImGui again.
    if (self.impl->cursor != ImGuiMouseCursor_None) self.impl->cursor = ImGuiMouseCursor_COUNT;
}
- (void)mouseExited:(NSEvent*)e {
    // To another window of wvt: that window sends the position.
    if (self.impl->panes && NativeWindow::Impl::viewUnderPointer()) return;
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
- (void)windowDidBecomeKey:(NSNotification*)n {
    if (!self.impl->panes) ImGui::GetIO().AddFocusEvent(true);
}
- (void)windowDidResignKey:(NSNotification*)n {
    if (self.impl->panes) return;  // updatePanes()
    ImGui::GetIO().AddFocusEvent(false);  // ImGui then lets go of all the keys and buttons
}
@end

@implementation WvtPaneDelegate
- (BOOL)windowShouldClose:(NSWindow*)w {
    if (self.viewport) self.viewport->PlatformRequestClose = true;  // ImGui closes the pane, then its window
    return NO;
}
@end

void NativeWindow::Impl::createPane(ImGuiViewport* vp) {
    @autoreleasepool {
        auto* p = new Pane;
        vp->PlatformUserData = p;
        p->decorated = !(vp->Flags & ImGuiViewportFlags_NoDecoration);
        NSWindowStyleMask style = NSWindowStyleMaskBorderless;  // cannot take the keys from its parent
        if (p->decorated) {
            style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable;
            const ImGuiWindow* iw = ((ImGuiViewportP*)vp)->Window;
            if (!iw || !(iw->Flags & (ImGuiWindowFlags_AlwaysAutoResize | ImGuiWindowFlags_NoResize)))
                style |= NSWindowStyleMaskResizable;
        }
        const NSRect r = NSMakeRect(vp->Pos.x / scale, screenTop() - (vp->Pos.y + vp->Size.y) / scale,
                                    std::max(1.0, vp->Size.x / scale), std::max(1.0, vp->Size.y / scale));
        p->window = [[NSWindow alloc] initWithContentRect:r
                                                styleMask:style
                                                  backing:NSBackingStoreBuffered
                                                    defer:NO];
        [p->window setReleasedWhenClosed:NO];
        [p->window setAcceptsMouseMovedEvents:YES];
        [p->window setRestorable:NO];
        // A pane opens on the space of a full-screen main window.
        [p->window setCollectionBehavior:NSWindowCollectionBehaviorFullScreenAuxiliary];
        [p->window setAnimationBehavior:NSWindowAnimationBehaviorNone];
        if (p->decorated) {
            p->delegate = [[WvtPaneDelegate alloc] init];
            p->delegate.viewport = vp;
            [p->window setDelegate:p->delegate];
        } else {
            [p->window setLevel:NSFloatingWindowLevel];
            [p->window setHidesOnDeactivate:YES];
            [p->window setHasShadow:YES];
        }
        p->view = [[WvtView alloc] initWithFrame:NSMakeRect(0, 0, r.size.width, r.size.height)];
        p->view.impl = this;
        p->view.viewport = vp;
        [p->view setWantsLayer:YES];
        [p->view setWantsBestResolutionOpenGLSurface:YES];
        [p->window setContentView:p->view];
        [p->window makeFirstResponder:p->view];
        if (gl) {
            // The textures and the font are those of the main window.
            p->glc = [[NSOpenGLContext alloc] initWithFormat:[glc pixelFormat] shareContext:glc];
            if (!p->glc) LOG_ERROR("cocoa", "no OpenGL context for the window of a pane");
        } else {
            p->view.layer.contentsGravity = kCAGravityResize;
        }
    }
}

void NativeWindow::Impl::destroyPane(ImGuiViewport* vp) {
    auto* p = (Pane*)vp->PlatformUserData;
    vp->PlatformUserData = nullptr;
    if (!p) return;  // the main window
    @autoreleasepool {
        const bool wasKey = [p->window isKeyWindow];
        if (p->glc) {
            [p->glc clearDrawable];
            [glc makeCurrentContext];
        }
        p->view.viewport = nullptr;
        p->delegate.viewport = nullptr;
        [p->window setDelegate:nil];
        [p->window close];
        if (wasKey && !closeRequested) [window makeKeyWindow];
    }
    delete p;
}

void NativeWindow::Impl::showPane(ImGuiViewport* vp) {
    auto* p = (Pane*)vp->PlatformUserData;
    if (p->decorated && !(vp->Flags & ImGuiViewportFlags_NoFocusOnAppearing)) [p->window makeKeyAndOrderFront:nil];
    else [p->window orderFront:nil];
}

// Makes the context of a pane current, and fits the frame of ImGui to its pixels.
bool NativeWindow::Impl::preparePaneGL(ImGuiViewport* vp) {
    auto* p = (Pane*)vp->PlatformUserData;
    if (!p || !p->glc) return false;
    if (!p->attached) {
        [p->glc setView:p->view];
        GLint zero = 0;
        [p->glc setValues:&zero forParameter:NSOpenGLContextParameterSwapInterval];
        p->attached = true;
    }
    updatePaneSize(p);
    [p->glc makeCurrentContext];
    ImDrawData* dd = vp->DrawData;
    if (dd && dd->DisplaySize.x > 0 && dd->DisplaySize.y > 0)
        dd->FramebufferScale = ImVec2(p->fbw / dd->DisplaySize.x, p->fbh / dd->DisplaySize.y);
    return true;
}

bool NativeWindow::enablePaneWindows() {
    if (!d->window) return false;
    ImGuiIO& io = ImGui::GetIO();
    io.ConfigFlags |= ImGuiConfigFlags_ViewportsEnable;
    io.BackendFlags |= ImGuiBackendFlags_PlatformHasViewports | ImGuiBackendFlags_RendererHasViewports |
                       ImGuiBackendFlags_HasMouseHoveredViewport;
    // The callbacks have no user data of their own: the clipboard's is this window.
    ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
    static const auto self = [] { return (Impl*)ImGui::GetPlatformIO().Platform_ClipboardUserData; };
    static const auto winOf = [](ImGuiViewport* vp) {
        auto* p = (Pane*)vp->PlatformUserData;
        return p ? p->window : self()->window;
    };
    pio.Platform_CreateWindow = [](ImGuiViewport* vp) { self()->createPane(vp); };
    pio.Platform_DestroyWindow = [](ImGuiViewport* vp) { self()->destroyPane(vp); };
    pio.Platform_ShowWindow = [](ImGuiViewport* vp) { self()->showPane(vp); };
    pio.Platform_GetWindowPos = [](ImGuiViewport* vp) { return self()->contentPos(winOf(vp)); };
    pio.Platform_SetWindowPos = [](ImGuiViewport* vp, ImVec2 pos) {
        NSWindow* w = winOf(vp);
        const double s = self()->scale;
        const NSRect c = [w contentRectForFrameRect:[w frame]];
        const NSRect n = NSMakeRect(pos.x / s, Impl::screenTop() - pos.y / s - c.size.height, c.size.width, c.size.height);
        [w setFrameOrigin:[w frameRectForContentRect:n].origin];
    };
    pio.Platform_GetWindowSize = [](ImGuiViewport* vp) { return self()->contentSize(winOf(vp)); };
    pio.Platform_SetWindowSize = [](ImGuiViewport* vp, ImVec2 size) {
        NSWindow* w = winOf(vp);
        const double s = self()->scale;
        const NSRect c = [w contentRectForFrameRect:[w frame]];
        const double nw = std::max(1.0, size.x / s), nh = std::max(1.0, size.y / s);
        // The top left corner stays.
        [w setFrame:[w frameRectForContentRect:NSMakeRect(NSMinX(c), NSMaxY(c) - nh, nw, nh)] display:NO];
    };
    pio.Platform_SetWindowFocus = [](ImGuiViewport* vp) {
        auto* p = (Pane*)vp->PlatformUserData;
        if (p && !p->decorated) [p->window orderFront:nil];
        else [winOf(vp) makeKeyAndOrderFront:nil];
    };
    pio.Platform_GetWindowFocus = [](ImGuiViewport* vp) { return (bool)[winOf(vp) isKeyWindow]; };
    pio.Platform_GetWindowMinimized = [](ImGuiViewport* vp) { return (bool)[winOf(vp) isMiniaturized]; };
    pio.Platform_SetWindowTitle = [](ImGuiViewport* vp, const char* title) {
        @autoreleasepool {
            NSString* t = [NSString stringWithUTF8String:title];
            [winOf(vp) setTitle:t ? t : @"wvt"];
        }
    };
    pio.Platform_UpdateWindow = [](ImGuiViewport* vp) {
        [winOf(vp) setIgnoresMouseEvents:(vp->Flags & ImGuiViewportFlags_NoInputs) != 0];
    };
    d->panes = true;
    d->updateMonitors();
    return true;
}

void NativeWindow::renderPaneWindows() {
    @autoreleasepool {
        ImGui::UpdatePlatformWindows();
        const ImVec4 bg = ImGui::GetStyleColorVec4(ImGuiCol_WindowBg);
        for (ImGuiViewport* vp : ImGui::GetPlatformIO().Viewports) {
            auto* p = (Pane*)vp->PlatformUserData;
            if (!p || !vp->DrawData || (vp->Flags & ImGuiViewportFlags_IsMinimized)) continue;
            if (d->gl) {
                if (!d->preparePaneGL(vp)) continue;
                platform::glDrawFrame(p->fbw, p->fbh, vp->DrawData, bg);
                [p->glc flushBuffer];
                continue;
            }
            const int w = std::max(1, (int)vp->Size.x), h = std::max(1, (int)vp->Size.y);
            if (w != p->sww || h != p->swh) p->sw.resize(p->sww = w, p->swh = h);
            p->sw.clear(ImGui::GetColorU32(bg));
            p->sw.render(vp->DrawData);
            Impl::presentSoftware(p->sw, w, h, p->view);
        }
        if (d->gl) [d->glc makeCurrentContext];  // App makes its textures in it
    }
}

void NativeWindow::readPane(ImGuiViewport* vp, int& w, int& h, std::vector<uint8_t>& rgb) {
    w = h = 0;
    auto* p = (Pane*)vp->PlatformUserData;
    if (!p) return;
    if (d->gl) {
        if (!d->preparePaneGL(vp)) return;
        w = p->fbw;
        h = p->fbh;
        platform::glReadFrame(w, h, vp->DrawData, ImGui::GetStyleColorVec4(ImGuiCol_WindowBg), rgb);
        [d->glc makeCurrentContext];
    } else if (p->sww > 0) {
        w = p->sww;
        h = p->swh;
        platform::swReadFrame(p->sw, w, h, rgb);
    }
}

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
    if (d->panes) {
        d->closeRequested = true;
        ImGui::DestroyPlatformWindows();
        d->panes = false;
        ImGui::GetIO().ConfigFlags &= ~ImGuiConfigFlags_ViewportsEnable;
    }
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
        [NSWindow setAllowsAutomaticWindowTabbing:NO];  // a pane is not a tab of the main window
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
            if ([e type] == NSEventTypeKeyUp && [[[e window] contentView] isKindOfClass:[WvtView class]]) {
                [[[e window] contentView] keyUp:e];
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
    if (d->panes) d->updatePanes();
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
    Impl::presentSoftware(d->sw, d->w, d->h, d->view);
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
