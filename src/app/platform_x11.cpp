#include "app/platform_window.h"

#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/keysym.h>
#include <GL/gl.h>
#include <GL/glx.h>
#include <fcntl.h>
#include <sys/select.h>
#include <unistd.h>

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <vector>

#include "imgui_impl_opengl2.h"
#include "imgui_internal.h"  // the flags of the ImGui window of a viewport
#include "app/platform_gl.h"
#include "common/log.h"
#include "app/sw_renderer.h"

namespace {
int g_xerror = 0;
int xErrorHandler(Display*, XErrorEvent* e) {
    g_xerror = e->error_code;
    return 0;
}

ImGuiKey mapKey(KeySym k) {
    if (k >= XK_a && k <= XK_z) return (ImGuiKey)(ImGuiKey_A + (k - XK_a));
    if (k >= XK_A && k <= XK_Z) return (ImGuiKey)(ImGuiKey_A + (k - XK_A));
    if (k >= XK_0 && k <= XK_9) return (ImGuiKey)(ImGuiKey_0 + (k - XK_0));
    if (k >= XK_F1 && k <= XK_F12) return (ImGuiKey)(ImGuiKey_F1 + (k - XK_F1));
    if (k >= XK_KP_0 && k <= XK_KP_9) return (ImGuiKey)(ImGuiKey_Keypad0 + (k - XK_KP_0));
    switch (k) {
        case XK_Tab: case XK_ISO_Left_Tab: return ImGuiKey_Tab;
        case XK_Left: return ImGuiKey_LeftArrow;
        case XK_Right: return ImGuiKey_RightArrow;
        case XK_Up: return ImGuiKey_UpArrow;
        case XK_Down: return ImGuiKey_DownArrow;
        case XK_Page_Up: return ImGuiKey_PageUp;
        case XK_Page_Down: return ImGuiKey_PageDown;
        case XK_Home: return ImGuiKey_Home;
        case XK_End: return ImGuiKey_End;
        case XK_Insert: return ImGuiKey_Insert;
        case XK_Delete: return ImGuiKey_Delete;
        case XK_BackSpace: return ImGuiKey_Backspace;
        case XK_space: return ImGuiKey_Space;
        case XK_Return: return ImGuiKey_Enter;
        case XK_KP_Enter: return ImGuiKey_KeypadEnter;
        case XK_Escape: return ImGuiKey_Escape;
        case XK_apostrophe: return ImGuiKey_Apostrophe;
        case XK_comma: return ImGuiKey_Comma;
        case XK_minus: return ImGuiKey_Minus;
        case XK_period: return ImGuiKey_Period;
        case XK_slash: return ImGuiKey_Slash;
        case XK_semicolon: return ImGuiKey_Semicolon;
        case XK_equal: return ImGuiKey_Equal;
        case XK_plus: return ImGuiKey_Equal;
        case XK_bracketleft: return ImGuiKey_LeftBracket;
        case XK_backslash: return ImGuiKey_Backslash;
        case XK_bracketright: return ImGuiKey_RightBracket;
        case XK_grave: return ImGuiKey_GraveAccent;
        case XK_KP_Add: return ImGuiKey_KeypadAdd;
        case XK_KP_Subtract: return ImGuiKey_KeypadSubtract;
        case XK_KP_Decimal: return ImGuiKey_KeypadDecimal;
        case XK_Shift_L: return ImGuiKey_LeftShift;
        case XK_Shift_R: return ImGuiKey_RightShift;
        case XK_Control_L: return ImGuiKey_LeftCtrl;
        case XK_Control_R: return ImGuiKey_RightCtrl;
        case XK_Alt_L: case XK_Meta_L: return ImGuiKey_LeftAlt;
        case XK_Alt_R: case XK_Meta_R: return ImGuiKey_RightAlt;
        case XK_Super_L: return ImGuiKey_LeftSuper;
        case XK_Super_R: return ImGuiKey_RightSuper;
        default: return ImGuiKey_None;
    }
}
// STRING is Latin-1 (ICCCM). wvt keeps UTF-8.
std::string latin1ToUtf8(const unsigned char* s, size_t n) {
    std::string o;
    o.reserve(n);
    for (size_t i = 0; i < n; ++i) {
        if (s[i] < 0x80) {
            o += (char)s[i];
        } else {
            o += (char)(0xc0 | (s[i] >> 6));
            o += (char)(0x80 | (s[i] & 0x3f));
        }
    }
    return o;
}
std::string utf8ToLatin1(const std::string& s) {  // characters outside Latin-1 become '?'
    std::string o;
    for (size_t i = 0; i < s.size();) {
        const unsigned char c = (unsigned char)s[i];
        unsigned cp = c;
        int len = 1;
        if (c >= 0xf0) { cp = c & 0x07; len = 4; }
        else if (c >= 0xe0) { cp = c & 0x0f; len = 3; }
        else if (c >= 0xc0) { cp = c & 0x1f; len = 2; }
        for (int k = 1; k < len && i + k < s.size(); ++k) cp = (cp << 6) | ((unsigned char)s[i + k] & 0x3f);
        o += cp < 0x100 ? (char)cp : '?';
        i += len;
    }
    return o;
}

// The native window of a tool pane, or of a menu, a list or a tooltip that does
// not fit in its window (issue #190). ImGuiViewport::PlatformUserData.
struct Pane {
    Window win = 0;
    ImGuiViewport* viewport = nullptr;
    bool managed = false;    // the window manager gives it a title bar
    bool resizable = false;
    bool dirty = false;      // it moved or has a new size: read them before the next frame
    // The software renderer
    XImage* ximg = nullptr;
    std::vector<uint32_t> buf;
    SwRenderer sw;
    int w = 0, h = 0;
};
}  // namespace

struct NativeWindow::Impl {
    Display* dpy = nullptr;
    Window win = 0;
    Visual* visual = nullptr;
    int depth = 24;
    GLXContext glc = nullptr;
    bool gl = false;
    // The last frame, for readFrame(): it draws the frame again into the back
    // buffer. The front buffer cannot be read back on all GLX servers (Mesa on
    // Xvfb or in a container gives black). Valid until the next ImGui::NewFrame.
    ImDrawData* lastDraw = nullptr;
    ImVec4 lastClear;
    GC gc = 0;
    XImage* ximg = nullptr;
    std::vector<uint32_t> xbuf;
    SwRenderer sw;
    SwTexture fontTex;
    Atom wmDelete = 0, clipboard = 0, utf8 = 0, targets = 0, wvtProp = 0, text = 0, incr = 0;
    Time lastTime = CurrentTime;  // the last input event: selections use real times (ICCCM)
    unsigned cmdMask = 0;         // macOS: the X modifier of the Command key, which acts as Ctrl
    unsigned altMask = 0;         // macOS: the X modifiers of the Alt keys
    // When Command and Alt are on the same X modifier (Xvfb, and XQuartz with
    // some key settings), the state cannot tell them apart: the key that is
    // down does (issue #80: Alt+click must not be Ctrl+click).
    bool cmdDown = false, altDown = false;
    int w = 0, h = 0;
    int wakeFd[2] = {-1, -1};
    std::chrono::steady_clock::time_point last = std::chrono::steady_clock::now();
    std::string clipOut, clipIn;
    int rshift = 16, gshift = 8, bshift = 0;

    // Pane windows (issue #190). ImGui then has the coordinates of the root window.
    bool panesOn = false;
    std::vector<Pane*> panes;
    Colormap cmap = 0;
    Window hover = 0, focus = 0;  // the windows of wvt with the pointer and with the keys
    bool focusSeen = false;       // the X server told about the focus
    bool mainMoved = true, screenChanged = true;
    int mainX = 0, mainY = 0;

    Pane* paneOf(Window id) const {
        for (Pane* p : panes)
            if (p->win == id) return p;
        return nullptr;
    }

    // Where the contents of a window are on the root window.
    void rootPos(Window id, int& x, int& y) const {
        Window child;
        XTranslateCoordinates(dpy, id, DefaultRootWindow(dpy), 0, 0, &x, &y, &child);
    }

    // One display for all the screens (as the X server gives without RandR), less the panels of the desktop.
    void updateMonitors() {
        const int screen = DefaultScreen(dpy);
        ImGuiPlatformMonitor m;
        m.MainPos = m.WorkPos = ImVec2(0, 0);
        m.MainSize = m.WorkSize = ImVec2((float)DisplayWidth(dpy, screen), (float)DisplayHeight(dpy, screen));
        Atom type;
        int fmt;
        unsigned long n = 0, rest;
        unsigned char* data = nullptr;
        if (XGetWindowProperty(dpy, DefaultRootWindow(dpy), XInternAtom(dpy, "_NET_WORKAREA", False), 0, 4, False,
                               XA_CARDINAL, &type, &fmt, &n, &rest, &data) == Success && data && fmt == 32 && n == 4) {
            const long* v = (const long*)data;
            if (v[2] > 0 && v[3] > 0) {
                m.WorkPos = ImVec2((float)v[0], (float)v[1]);
                m.WorkSize = ImVec2((float)v[2], (float)v[3]);
            }
        }
        if (data) XFree(data);
        ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
        pio.Monitors.resize(0);
        pio.Monitors.push_back(m);
    }

    // Before each frame: where the user or the window manager put the windows.
    void updatePanes() {
        if (screenChanged) updateMonitors();
        screenChanged = false;
        if (mainMoved) rootPos(win, mainX, mainY);
        mainMoved = false;
        for (Pane* p : panes) {
            if (!p->dirty) continue;
            p->dirty = false;
            ImVec2 at, size;
            if (!geometry(p->win, at, size)) continue;
            if (at.x != p->viewport->Pos.x || at.y != p->viewport->Pos.y) p->viewport->PlatformRequestMove = true;
            if (size.x != p->viewport->Size.x || size.y != p->viewport->Size.y) p->viewport->PlatformRequestResize = true;
        }
        ImGuiIO& io = ImGui::GetIO();
        // Not from each FocusIn and FocusOut: from one window of wvt to another, wvt keeps the focus.
        // Until the first of them, wvt has the focus.
        io.AddFocusEvent(focus != 0 || !focusSeen);
        const Pane* p = paneOf(hover);
        io.AddMouseViewportEvent(p ? p->viewport->ID : hover == win ? ImGui::GetMainViewport()->ID : 0);
    }

    bool geometry(Window id, ImVec2& at, ImVec2& size) const {
        XWindowAttributes a;
        if (!XGetWindowAttributes(dpy, id, &a)) return false;
        int x = 0, y = 0;
        rootPos(id, x, y);
        at = ImVec2((float)x, (float)y);
        size = ImVec2((float)a.width, (float)a.height);
        return true;
    }

    void sizeHints(const Pane* p, int x, int y, int pw, int ph) const {
        XSizeHints h{};
        // Static: the position is that of the contents, not of the title bar.
        h.flags = USPosition | PPosition | USSize | PSize | PWinGravity;
        h.x = x;
        h.y = y;
        h.width = pw;
        h.height = ph;
        h.win_gravity = StaticGravity;
        if (!p->resizable) {
            h.flags |= PMinSize | PMaxSize;
            h.min_width = h.max_width = pw;
            h.min_height = h.max_height = ph;
        }
        XSetWMNormalHints(dpy, p->win, &h);
    }

    void nameWindow(Window id, const char* title) const {
        XStoreName(dpy, id, title);
        XChangeProperty(dpy, id, XInternAtom(dpy, "_NET_WM_NAME", False), utf8, 8, PropModeReplace,
                        (const unsigned char*)title, (int)strlen(title));
    }

    void createPane(ImGuiViewport* vp) {
        auto* p = new Pane;
        p->viewport = vp;
        p->managed = !(vp->Flags & ImGuiViewportFlags_NoDecoration);
        const ImGuiWindow* iw = ((ImGuiViewportP*)vp)->Window;
        p->resizable = !iw || !(iw->Flags & (ImGuiWindowFlags_AlwaysAutoResize | ImGuiWindowFlags_NoResize));
        XSetWindowAttributes a{};
        a.colormap = cmap;
        a.event_mask = ExposureMask | KeyPressMask | KeyReleaseMask | ButtonPressMask | ButtonReleaseMask |
                       PointerMotionMask | StructureNotifyMask | FocusChangeMask | EnterWindowMask | LeaveWindowMask;
        a.override_redirect = !p->managed;  // a list or a menu: no title bar, and it does not take the keys
        const int x = (int)vp->Pos.x, y = (int)vp->Pos.y;
        const int pw = std::max(1, (int)vp->Size.x), ph = std::max(1, (int)vp->Size.y);
        p->win = XCreateWindow(dpy, DefaultRootWindow(dpy), x, y, pw, ph, 0, depth, InputOutput, visual,
                               CWColormap | CWEventMask | CWBorderPixel | CWBackPixel | CWOverrideRedirect, &a);
        XClassHint ch{(char*)"wvt", (char*)"Wvt"};
        XSetClassHint(dpy, p->win, &ch);
        if (p->managed) {
            XSetWMProtocols(dpy, p->win, &wmDelete, 1);
            sizeHints(p, x, y, pw, ph);
        }
        panes.push_back(p);
        vp->PlatformUserData = p;
        vp->PlatformHandle = (void*)(intptr_t)p->win;
    }

    void destroyPane(ImGuiViewport* vp) {
        auto* p = (Pane*)vp->PlatformUserData;
        vp->PlatformUserData = vp->PlatformHandle = nullptr;
        if (!p) return;  // the main window
        if (gl) glXMakeCurrent(dpy, win, glc);
        if (p->ximg) {
            p->ximg->data = nullptr;
            XDestroyImage(p->ximg);
        }
        if (hover == p->win) hover = 0;
        if (focus == p->win) focus = 0;
        XDestroyWindow(dpy, p->win);
        XFlush(dpy);
        panes.erase(std::find(panes.begin(), panes.end(), p));
        delete p;
    }

    // The software renderer: the frame of a pane to its window.
    void presentPane(Pane* p, const ImVec4& bg) {
        const int pw = std::max(1, (int)p->viewport->Size.x), ph = std::max(1, (int)p->viewport->Size.y);
        if (!p->ximg || pw != p->w || ph != p->h) {
            if (p->ximg) {
                p->ximg->data = nullptr;
                XDestroyImage(p->ximg);
            }
            p->w = pw;
            p->h = ph;
            p->buf.assign((size_t)pw * ph, 0);
            p->ximg = XCreateImage(dpy, visual, depth, ZPixmap, 0, (char*)p->buf.data(), pw, ph, 32, 0);
            p->sw.resize(pw, ph);
        }
        p->sw.clear(ImGui::ColorConvertFloat4ToU32(bg));
        p->sw.render(p->viewport->DrawData);
        toVisual(p->sw, p->buf);
        XPutImage(dpy, p->win, gc, p->ximg, 0, 0, 0, 0, pw, ph);
    }

    // The pixels of the software renderer in the byte order of the visual.
    void toVisual(const SwRenderer& from, std::vector<uint32_t>& to) const {
        const uint32_t* src = from.pixels();
        for (size_t i = 0; i < to.size(); ++i) {
            const uint32_t p = src[i];
            to[i] = ((p & 0xff) << rshift) | (((p >> 8) & 0xff) << gshift) | (((p >> 16) & 0xff) << bshift);
        }
    }

    void createXImage() {
        if (gl) return;
        if (ximg) {
            ximg->data = nullptr;
            XDestroyImage(ximg);
            ximg = nullptr;
        }
        xbuf.assign((size_t)w * h, 0);
        ximg = XCreateImage(dpy, visual, depth, ZPixmap, 0, (char*)xbuf.data(), w, h, 32, 0);
        sw.resize(w, h);
    }

    void handleSelectionRequest(const XSelectionRequestEvent& req) {
        XSelectionEvent ev{};
        ev.type = SelectionNotify;
        ev.display = req.display;
        ev.requestor = req.requestor;
        ev.selection = req.selection;
        ev.target = req.target;
        ev.time = req.time;
        ev.property = None;
        // An obsolete client gives no property: use the target (ICCCM).
        const Atom prop = req.property != None ? req.property : req.target;
        // Larger than one request: refuse instead of an X error that would
        // stop wvt. Clipboard text from wvt is short.
        const size_t maxBytes = (size_t)std::max(XExtendedMaxRequestSize(dpy), XMaxRequestSize(dpy)) * 4 - 1024;
        if (req.target == targets) {
            Atom list[] = {targets, utf8, XA_STRING, text};
            XChangeProperty(dpy, req.requestor, prop, XA_ATOM, 32, PropModeReplace, (unsigned char*)list, 4);
            ev.property = prop;
        } else if ((req.target == utf8 || req.target == text) && clipOut.size() <= maxBytes) {
            // TEXT: the owner picks the encoding, and says so in the type.
            XChangeProperty(dpy, req.requestor, prop, utf8, 8, PropModeReplace, (const unsigned char*)clipOut.data(),
                            (int)clipOut.size());
            ev.property = prop;
        } else if (req.target == XA_STRING && clipOut.size() <= maxBytes) {
            const std::string l1 = utf8ToLatin1(clipOut);
            XChangeProperty(dpy, req.requestor, prop, XA_STRING, 8, PropModeReplace, (const unsigned char*)l1.data(),
                            (int)l1.size());
            ev.property = prop;
        }
        XSendEvent(dpy, req.requestor, False, 0, (XEvent*)&ev);
        XFlush(dpy);
    }

    // Waits for an event of `type` on our window, up to `ms` milliseconds.
    // Other events stay in the queue for pumpEvents().
    bool waitEvent(int type, XEvent& ev, int ms) {
        const auto until = std::chrono::steady_clock::now() + std::chrono::milliseconds(ms);
        while (!XCheckTypedWindowEvent(dpy, win, type, &ev)) {
            if (std::chrono::steady_clock::now() > until) return false;
            usleep(1000);
        }
        return true;
    }

    // Reads and deletes our property. False if it is not there.
    bool takeProperty(Atom& type, std::string& out) {
        out.clear();
        long offset = 0;
        for (;;) {
            Atom t;
            int fmt;
            unsigned long n, rest;
            unsigned char* data = nullptr;
            if (XGetWindowProperty(dpy, win, wvtProp, offset, 1 << 20, False, AnyPropertyType, &t, &fmt, &n, &rest,
                                   &data) != Success || t == None) {
                if (data) XFree(data);
                return false;
            }
            const size_t bytes = n * (size_t)(fmt == 32 ? sizeof(long) : fmt / 8);
            out.append((const char*)data, bytes);
            XFree(data);
            type = t;
            offset += (long)(bytes / 4);
            if (rest == 0) break;
        }
        XDeleteProperty(dpy, win, wvtProp);
        XFlush(dpy);
        return true;
    }

    // Asks the CLIPBOARD owner for `target`. Large texts come in parts (INCR).
    bool convert(Atom target, Atom& type, std::string& out) {
        XDeleteProperty(dpy, win, wvtProp);
        XConvertSelection(dpy, clipboard, target, wvtProp, win, lastTime);
        XFlush(dpy);
        XEvent ev;
        if (!waitEvent(SelectionNotify, ev, 500) || ev.xselection.property == None) return false;
        // Throw away PropertyNotify events from before the transfer.
        while (XCheckTypedWindowEvent(dpy, win, PropertyNotify, &ev)) {}
        if (!takeProperty(type, out)) return false;
        if (type != incr) return true;
        // INCR: each delete of the property asks for the next part; an empty
        // part ends it.
        std::string all, part;
        for (;;) {
            bool got = false;
            while (!got) {
                if (!waitEvent(PropertyNotify, ev, 2000)) return false;
                got = ev.xproperty.atom == wvtProp && ev.xproperty.state == PropertyNewValue;
            }
            if (!takeProperty(type, part)) return false;
            if (part.empty()) break;
            all += part;
        }
        out.swap(all);
        return true;
    }

    // The swap of a pane does not wait for the display: with a wait for each
    // window, the frame rate goes down with each open pane.
    void noVsync(Window id) const {
        using Fn = void (*)(Display*, GLXDrawable, int);
        static const Fn fn = [this] {
            const char* ext = glXQueryExtensionsString(dpy, DefaultScreen(dpy));
            return ext && strstr(ext, "GLX_EXT_swap_control")
                       ? (Fn)glXGetProcAddressARB((const GLubyte*)"glXSwapIntervalEXT")
                       : nullptr;
        }();
        if (fn) fn(dpy, id, 0);
    }

    const char* getClipboard() {
        Window owner = XGetSelectionOwner(dpy, clipboard);
        if (owner == win) return clipOut.c_str();
        clipIn.clear();
        if (owner == None) return clipIn.c_str();
        // UTF-8 first; an older program may offer only STRING (Latin-1) or TEXT.
        Atom type = None;
        std::string data;
        for (Atom target : {utf8, (Atom)XA_STRING, text}) {
            if (!convert(target, type, data)) continue;
            clipIn = type == XA_STRING ? latin1ToUtf8((const unsigned char*)data.data(), data.size()) : data;
            break;
        }
        return clipIn.c_str();
    }

    void setClipboard(const char* s) {
        clipOut = s ? s : "";
        XSetSelectionOwner(dpy, clipboard, win, lastTime);
        if (XGetSelectionOwner(dpy, clipboard) != win) LOG_WARN("x11", "could not take the clipboard");
        XFlush(dpy);
    }

    void handle(XEvent& ev) {
        ImGuiIO& io = ImGui::GetIO();
        auto mods = [&](unsigned state) {
            const bool shared = (state & cmdMask & altMask) != 0;
            const bool cmd = shared ? cmdDown : (state & cmdMask) != 0;
            io.AddKeyEvent(ImGuiMod_Ctrl, (state & ControlMask) != 0 || cmd);
            io.AddKeyEvent(ImGuiMod_Shift, (state & ShiftMask) != 0);
            io.AddKeyEvent(ImGuiMod_Alt, shared ? altDown : (state & Mod1Mask) != 0);
            io.AddKeyEvent(ImGuiMod_Super, (state & Mod4Mask) != 0);
        };
        // The position: in the window, or with pane windows on the root window.
        auto pos = [&](int x, int y, int rx, int ry) {
            if (panesOn) io.AddMousePosEvent((float)rx, (float)ry);
            else io.AddMousePosEvent((float)x, (float)y);
        };
        switch (ev.type) {
            case ReparentNotify:  // the window manager put it in its frame
            case MapNotify:
                if (Pane* p = paneOf(ev.xany.window)) p->dirty = true;
                else mainMoved = true;
                break;
            case ConfigureNotify:
                if (ev.xconfigure.window == DefaultRootWindow(dpy)) {
                    screenChanged = true;
                    break;
                }
                if (Pane* p = paneOf(ev.xconfigure.window)) {
                    p->dirty = true;
                    break;
                }
                if (ev.xconfigure.window != win) break;  // a window that is closed now
                mainMoved = true;
                if (ev.xconfigure.width != w || ev.xconfigure.height != h) {
                    w = ev.xconfigure.width;
                    h = ev.xconfigure.height;
                    createXImage();
                }
                break;
            case MotionNotify:
                lastTime = ev.xmotion.time;
                mods(ev.xmotion.state);
                hover = ev.xmotion.window;
                pos(ev.xmotion.x, ev.xmotion.y, ev.xmotion.x_root, ev.xmotion.y_root);
                break;
            case EnterNotify:
                hover = ev.xcrossing.window;
                pos(ev.xcrossing.x, ev.xcrossing.y, ev.xcrossing.x_root, ev.xcrossing.y_root);
                break;
            case LeaveNotify:
                if (hover == ev.xcrossing.window) hover = 0;
                io.AddMousePosEvent(-FLT_MAX, -FLT_MAX);
                break;
            case ButtonPress:
            case ButtonRelease: {
                bool down = ev.type == ButtonPress;
                lastTime = ev.xbutton.time;
                mods(ev.xbutton.state);
                hover = ev.xbutton.window;
                // A click with no focus (a window manager that gives none): ImGui
                // lets go of the buttons of a program without the focus.
                if (!focus) focus = win;
                pos(ev.xbutton.x, ev.xbutton.y, ev.xbutton.x_root, ev.xbutton.y_root);
                switch (ev.xbutton.button) {
                    case 1: io.AddMouseButtonEvent(0, down); break;
                    case 2: io.AddMouseButtonEvent(2, down); break;
                    case 3: io.AddMouseButtonEvent(1, down); break;
                    case 4: if (down) io.AddMouseWheelEvent(0, 1); break;
                    case 5: if (down) io.AddMouseWheelEvent(0, -1); break;
                    case 6: if (down) io.AddMouseWheelEvent(1, 0); break;
                    case 7: if (down) io.AddMouseWheelEvent(-1, 0); break;
                    default: break;
                }
                break;
            }
            case KeyPress:
            case KeyRelease: {
                bool down = ev.type == KeyPress;
                lastTime = ev.xkey.time;
                // Suppress auto-repeat release/press pairs being treated as releases.
                if (!down && XEventsQueued(dpy, QueuedAfterReading)) {
                    XEvent nev;
                    XPeekEvent(dpy, &nev);
                    if (nev.type == KeyPress && nev.xkey.time == ev.xkey.time && nev.xkey.keycode == ev.xkey.keycode)
                        break;
                }
                char buf[32];
                KeySym ks = 0;
                int len = XLookupString(&ev.xkey, buf, sizeof(buf) - 1, &ks, nullptr);
                KeySym base = XLookupKeysym(&ev.xkey, 0);
                if (base == XK_Alt_L || base == XK_Alt_R) altDown = down;
                if (base == XK_Meta_L || base == XK_Meta_R || base == XK_Super_L || base == XK_Super_R) cmdDown = down;
                mods(ev.xkey.state);
                ImGuiKey k = mapKey(base);
                if (k == ImGuiKey_None) k = mapKey(ks);
                if (k != ImGuiKey_None) io.AddKeyEvent(k, down);
                if (down && !(ev.xkey.state & (ControlMask | cmdMask))) {
                    if (ks >= 0x01000100 && ks <= 0x0110ffff) {
                        // A Unicode keysym: XLookupString gives only Latin-1.
                        io.AddInputCharacter((unsigned)(ks - 0x01000000));
                    } else if (len > 0) {
                        buf[len] = 0;
                        for (int i = 0; i < len; ++i)
                            if ((unsigned char)buf[i] >= 32 && buf[i] != 127) io.AddInputCharacter((unsigned char)buf[i]);
                    }
                }
                break;
            }
            case FocusIn:
                focus = ev.xfocus.window;
                focusSeen = true;
                if (!panesOn) io.AddFocusEvent(true);
                break;
            case FocusOut:
                cmdDown = altDown = false;  // a key let go in another window sends no release here
                if (focus == ev.xfocus.window) focus = 0;
                focusSeen = true;
                if (!panesOn) io.AddFocusEvent(false);
                break;
            case SelectionRequest: handleSelectionRequest(ev.xselectionrequest); break;
            case SelectionClear:
                if (ev.xselectionclear.selection == clipboard) clipOut.clear();  // another program owns it now
                break;
            default: break;
        }
    }
};

NativeWindow::NativeWindow() : d(new Impl) {}

// The X server gives no usable scale.
float NativeWindow::systemScale() { return 1.f; }

NativeWindow::~NativeWindow() {
    if (!d->dpy) return;
    if (d->panesOn) {
        ImGui::DestroyPlatformWindows();
        ImGui::GetIO().ConfigFlags &= ~ImGuiConfigFlags_ViewportsEnable;
    }
    if (d->gl) {
        ImGui_ImplOpenGL2_Shutdown();
        glXMakeCurrent(d->dpy, None, nullptr);
        glXDestroyContext(d->dpy, d->glc);
    }
    if (d->ximg) {
        d->ximg->data = nullptr;
        XDestroyImage(d->ximg);
    }
    if (d->gc) XFreeGC(d->dpy, d->gc);
    XDestroyWindow(d->dpy, d->win);
    XCloseDisplay(d->dpy);
    if (d->wakeFd[0] >= 0) { close(d->wakeFd[0]); close(d->wakeFd[1]); }
}

bool NativeWindow::create(const char* title, int w, int h, bool forceSoftware, std::string& err) {
    XInitThreads();
    d->dpy = XOpenDisplay(nullptr);
    if (!d->dpy) {
        const char* disp = envVar("DISPLAY");
        err = std::string("cannot open X display '") + (disp ? disp : "(DISPLAY not set)") +
              "'. Start an X server (e.g. XQuartz on macOS) and set DISPLAY.";
        return false;
    }
    XSetErrorHandler(xErrorHandler);
    int screen = DefaultScreen(d->dpy);
    Window root = RootWindow(d->dpy, screen);

    XVisualInfo* vi = nullptr;
    if (!forceSoftware) {
        int eb, evb;
        if (glXQueryExtension(d->dpy, &eb, &evb)) {
            int attrs[] = {GLX_RGBA, GLX_DOUBLEBUFFER, GLX_RED_SIZE, 8, GLX_GREEN_SIZE, 8, GLX_BLUE_SIZE, 8, None};
            vi = glXChooseVisual(d->dpy, screen, attrs);
        }
    }
    if (vi) {
        d->visual = vi->visual;
        d->depth = vi->depth;
    } else {
        d->visual = DefaultVisual(d->dpy, screen);
        d->depth = DefaultDepth(d->dpy, screen);
        if (d->depth < 24) {
            err = "software renderer needs a 24/32-bit TrueColor visual";
            return false;
        }
        auto shiftOf = [](unsigned long m) { int s = 0; while (m && !(m & 1)) { m >>= 1; ++s; } return s; };
        d->rshift = shiftOf(d->visual->red_mask);
        d->gshift = shiftOf(d->visual->green_mask);
        d->bshift = shiftOf(d->visual->blue_mask);
    }

    XSetWindowAttributes swa{};
    swa.colormap = d->cmap = XCreateColormap(d->dpy, root, d->visual, AllocNone);
    swa.background_pixel = 0;
    swa.border_pixel = 0;
    swa.event_mask = ExposureMask | KeyPressMask | KeyReleaseMask | ButtonPressMask | ButtonReleaseMask |
                     PointerMotionMask | StructureNotifyMask | FocusChangeMask | EnterWindowMask | LeaveWindowMask |
                     PropertyChangeMask;
    d->w = w;
    d->h = h;
    d->win = XCreateWindow(d->dpy, root, 0, 0, w, h, 0, d->depth, InputOutput, d->visual,
                           CWColormap | CWEventMask | CWBorderPixel | CWBackPixel, &swa);
    d->wmDelete = XInternAtom(d->dpy, "WM_DELETE_WINDOW", False);
    XSetWMProtocols(d->dpy, d->win, &d->wmDelete, 1);
    d->clipboard = XInternAtom(d->dpy, "CLIPBOARD", False);
    d->utf8 = XInternAtom(d->dpy, "UTF8_STRING", False);
    d->targets = XInternAtom(d->dpy, "TARGETS", False);
    d->wvtProp = XInternAtom(d->dpy, "WVT_CLIP", False);
    d->text = XInternAtom(d->dpy, "TEXT", False);
    d->incr = XInternAtom(d->dpy, "INCR", False);
#ifdef __APPLE__
    // XQuartz: Command is Meta (or Super). Command-C, -V, -X and -A work as
    // the Control shortcuts, as macOS users expect.
    if (XModifierKeymap* mm = XGetModifierMapping(d->dpy)) {
        const KeyCode cmd[] = {XKeysymToKeycode(d->dpy, XK_Meta_L), XKeysymToKeycode(d->dpy, XK_Meta_R),
                               XKeysymToKeycode(d->dpy, XK_Super_L), XKeysymToKeycode(d->dpy, XK_Super_R)};
        const KeyCode alt[] = {XKeysymToKeycode(d->dpy, XK_Alt_L), XKeysymToKeycode(d->dpy, XK_Alt_R)};
        for (int m = Mod1MapIndex; m <= Mod5MapIndex; ++m)
            for (int k = 0; k < mm->max_keypermod; ++k) {
                const KeyCode kc = mm->modifiermap[m * mm->max_keypermod + k];
                for (KeyCode c : cmd)
                    if (kc && kc == c) d->cmdMask |= 1u << m;
                for (KeyCode c : alt)
                    if (kc && kc == c) d->altMask |= 1u << m;
            }
        XFreeModifiermap(mm);
    }
#endif
    XClassHint ch{(char*)"wvt", (char*)"Wvt"};
    XSetClassHint(d->dpy, d->win, &ch);
    setTitle(title);
    XMapWindow(d->dpy, d->win);

    if (vi) {
        g_xerror = 0;
        d->glc = glXCreateContext(d->dpy, vi, nullptr, True);
        if (!d->glc) d->glc = glXCreateContext(d->dpy, vi, nullptr, False);
        XSync(d->dpy, False);
        if (d->glc && !g_xerror && glXMakeCurrent(d->dpy, d->win, d->glc)) {
            d->gl = true;
        } else if (d->glc) {
            glXDestroyContext(d->dpy, d->glc);
            d->glc = nullptr;
        }
        XFree(vi);
    }
    if (!d->gl) {
        if (d->visual != DefaultVisual(d->dpy, screen)) {
            // GLX visual chosen but context failed: recreate with default visual
            XDestroyWindow(d->dpy, d->win);
            return create(title, w, h, true, err);
        }
        d->gc = XCreateGC(d->dpy, d->win, 0, nullptr);
        d->createXImage();
    }

    if (pipe(d->wakeFd) == 0) {
        fcntl(d->wakeFd[0], F_SETFL, O_NONBLOCK);
        fcntl(d->wakeFd[1], F_SETFL, O_NONBLOCK);
    }

    ImGuiIO& io = ImGui::GetIO();
    io.BackendPlatformName = "wvt_x11";
    // ImGui turns this on for every __APPLE__ build, and then swaps Ctrl and
    // Super in each key event: the X Control key became "Command", so no Ctrl
    // shortcut worked on macOS (copy, paste, Ctrl+G, Ctrl+click; issue #72).
    // This backend sends the X modifiers as they are, and Command as Ctrl.
    io.ConfigMacOSXBehaviors = false;
    io.BackendFlags |= ImGuiBackendFlags_HasMouseCursors;
    ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
    pio.Platform_ClipboardUserData = d.get();
    pio.Platform_GetClipboardTextFn = [](ImGuiContext*) -> const char* {
        return ((Impl*)ImGui::GetPlatformIO().Platform_ClipboardUserData)->getClipboard();
    };
    pio.Platform_SetClipboardTextFn = [](ImGuiContext*, const char* text) {
        ((Impl*)ImGui::GetPlatformIO().Platform_ClipboardUserData)->setClipboard(text);
    };
    if (d->gl) {
        ImGui_ImplOpenGL2_Init();
    } else {
        io.BackendRendererName = "wvt_software";
    }
    rebuildFonts();

    // Wait for the window to be mapped so the first frame has a real size.
    XEvent ev;
    for (int i = 0; i < 200; ++i) {
        if (XCheckTypedWindowEvent(d->dpy, d->win, MapNotify, &ev)) break;
        usleep(5000);
    }
    return true;
}

void NativeWindow::setTitle(const std::string& title) {
    if (!d->dpy) return;
    XStoreName(d->dpy, d->win, title.c_str());
    Atom netName = XInternAtom(d->dpy, "_NET_WM_NAME", False);
    XChangeProperty(d->dpy, d->win, netName, d->utf8, 8, PropModeReplace, (const unsigned char*)title.data(),
                    (int)title.size());
}

void NativeWindow::rebuildFonts() {
    ImGuiIO& io = ImGui::GetIO();
    if (d->gl) {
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
    if (!XPending(d->dpy) && timeoutSec > 0) {
        int xfd = ConnectionNumber(d->dpy);
        fd_set fds;
        FD_ZERO(&fds);
        FD_SET(xfd, &fds);
        int maxfd = xfd;
        if (d->wakeFd[0] >= 0) {
            FD_SET(d->wakeFd[0], &fds);
            maxfd = std::max(maxfd, d->wakeFd[0]);
        }
        timeval tv{(time_t)timeoutSec, (suseconds_t)((timeoutSec - (time_t)timeoutSec) * 1e6)};
        select(maxfd + 1, &fds, nullptr, nullptr, &tv);
    }
    if (d->wakeFd[0] >= 0) {
        char tmp[64];
        while (read(d->wakeFd[0], tmp, sizeof(tmp)) > 0) {}
    }
    while (XPending(d->dpy)) {
        XEvent ev;
        XNextEvent(d->dpy, &ev);
        if (ev.type == ClientMessage && (Atom)ev.xclient.data.l[0] == d->wmDelete) {
            if (ev.xclient.window == d->win) return false;
            if (Pane* p = d->paneOf(ev.xclient.window)) p->viewport->PlatformRequestClose = true;  // ImGui closes it
            continue;
        }
        d->handle(ev);
    }
    return true;
}

void NativeWindow::wake() {
    if (d->wakeFd[1] >= 0) {
        char c = 1;
        (void)!write(d->wakeFd[1], &c, 1);
    }
}

void NativeWindow::newFrame() {
    ImGuiIO& io = ImGui::GetIO();
    io.DisplaySize = ImVec2((float)d->w, (float)d->h);
    io.DisplayFramebufferScale = ImVec2(1, 1);
    auto now = std::chrono::steady_clock::now();
    float dt = std::chrono::duration<float>(now - d->last).count();
    io.DeltaTime = dt > 0 ? dt : 1.f / 60.f;
    d->last = now;
    d->lastDraw = nullptr;
    if (d->panesOn) d->updatePanes();
    if (d->gl) ImGui_ImplOpenGL2_NewFrame();
}

bool NativeWindow::enablePaneWindows() {
    if (!d->dpy) return false;
    // Without a window manager, a window has no title bar: the user could not
    // move or close a pane. A window manager is the one that redirects the root window.
    XWindowAttributes root;
    if (!XGetWindowAttributes(d->dpy, DefaultRootWindow(d->dpy), &root) ||
        !(root.all_event_masks & SubstructureRedirectMask)) {
        LOG_INFO("x11", "no window manager: the tool panes stay in the main window");
        return false;
    }
    ImGuiIO& io = ImGui::GetIO();
    io.ConfigFlags |= ImGuiConfigFlags_ViewportsEnable;
    io.BackendFlags |= ImGuiBackendFlags_PlatformHasViewports | ImGuiBackendFlags_RendererHasViewports |
                       ImGuiBackendFlags_HasMouseHoveredViewport;
    // The callbacks have no user data of their own: the clipboard's is this window.
    ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
    static const auto self = [] { return (Impl*)ImGui::GetPlatformIO().Platform_ClipboardUserData; };
    static const auto winOf = [](ImGuiViewport* vp) {
        auto* p = (Pane*)vp->PlatformUserData;
        return p ? p->win : self()->win;
    };
    pio.Platform_CreateWindow = [](ImGuiViewport* vp) { self()->createPane(vp); };
    pio.Platform_DestroyWindow = [](ImGuiViewport* vp) { self()->destroyPane(vp); };
    pio.Platform_ShowWindow = [](ImGuiViewport* vp) { XMapRaised(self()->dpy, winOf(vp)); };
    pio.Platform_GetWindowPos = [](ImGuiViewport* vp) {
        Impl* d = self();
        ImVec2 at = vp->Pos, size;
        if (!vp->PlatformUserData) return ImVec2((float)d->mainX, (float)d->mainY);
        d->geometry(winOf(vp), at, size);
        return at;
    };
    pio.Platform_SetWindowPos = [](ImGuiViewport* vp, ImVec2 at) {
        auto* p = (Pane*)vp->PlatformUserData;
        if (!p) return;
        if (p->managed) self()->sizeHints(p, (int)at.x, (int)at.y, std::max(1, (int)vp->Size.x), std::max(1, (int)vp->Size.y));
        XMoveWindow(self()->dpy, p->win, (int)at.x, (int)at.y);
    };
    pio.Platform_GetWindowSize = [](ImGuiViewport* vp) {
        ImVec2 at, size = vp->Size;
        self()->geometry(winOf(vp), at, size);
        return size;
    };
    pio.Platform_SetWindowSize = [](ImGuiViewport* vp, ImVec2 size) {
        auto* p = (Pane*)vp->PlatformUserData;
        if (!p) return;
        const int w = std::max(1, (int)size.x), h = std::max(1, (int)size.y);
        if (p->managed) self()->sizeHints(p, (int)vp->Pos.x, (int)vp->Pos.y, w, h);
        XResizeWindow(self()->dpy, p->win, w, h);
    };
    pio.Platform_SetWindowFocus = [](ImGuiViewport* vp) {
        Display* dpy = self()->dpy;
        const auto* p = (Pane*)vp->PlatformUserData;
        XRaiseWindow(dpy, winOf(vp));
        XWindowAttributes a;  // the X server refuses the focus for a window that is not on the screen
        if ((!p || p->managed) && XGetWindowAttributes(dpy, winOf(vp), &a) && a.map_state == IsViewable)
            XSetInputFocus(dpy, winOf(vp), RevertToParent, self()->lastTime);
    };
    pio.Platform_GetWindowFocus = [](ImGuiViewport* vp) { return self()->focus == winOf(vp); };
    pio.Platform_GetWindowMinimized = [](ImGuiViewport*) { return false; };  // the X server drops what it does not show
    pio.Platform_SetWindowTitle = [](ImGuiViewport* vp, const char* title) { self()->nameWindow(winOf(vp), title); };
    XSelectInput(d->dpy, DefaultRootWindow(d->dpy), StructureNotifyMask);  // the size of the screen
    d->panesOn = true;
    d->updatePanes();
    return true;
}

void NativeWindow::renderPaneWindows() {
    ImGui::UpdatePlatformWindows();
    const ImVec4 bg = ImGui::GetStyleColorVec4(ImGuiCol_WindowBg);
    bool drawn = false;
    for (Pane* p : d->panes) {
        const ImGuiViewport* vp = p->viewport;
        if (!vp->DrawData) continue;
        if (!d->gl) {
            d->presentPane(p, bg);
            continue;
        }
        // One context for all the windows: they have the same visual.
        if (!glXMakeCurrent(d->dpy, p->win, d->glc)) continue;
        drawn = true;
        platform::glDrawFrame((int)vp->Size.x, (int)vp->Size.y, vp->DrawData, bg);
        d->noVsync(p->win);
        glXSwapBuffers(d->dpy, p->win);
    }
    if (drawn) glXMakeCurrent(d->dpy, d->win, d->glc);
    XFlush(d->dpy);
}

void NativeWindow::readPane(ImGuiViewport* vp, int& w, int& h, std::vector<uint8_t>& rgb) {
    w = h = 0;
    auto* p = (Pane*)vp->PlatformUserData;
    if (!p) return;
    if (d->gl) {
        if (!glXMakeCurrent(d->dpy, p->win, d->glc)) return;
        w = (int)vp->Size.x;
        h = (int)vp->Size.y;
        platform::glReadFrame(w, h, vp->DrawData, ImGui::GetStyleColorVec4(ImGuiCol_WindowBg), rgb);
        glXMakeCurrent(d->dpy, d->win, d->glc);
    } else if (p->w > 0) {
        w = p->w;
        h = p->h;
        platform::swReadFrame(p->sw, w, h, rgb);
    }
}

void NativeWindow::render(ImDrawData* dd, const ImVec4& c) {
    if (d->gl) {
        platform::glDrawFrame(d->w, d->h, dd, c);
        glXSwapBuffers(d->dpy, d->win);
        d->lastDraw = dd;
        d->lastClear = c;
        return;
    }
    uint32_t cc = (uint32_t)(c.x * 255) | ((uint32_t)(c.y * 255) << 8) | ((uint32_t)(c.z * 255) << 16) | 0xff000000u;
    d->sw.clear(cc);
    d->sw.render(dd);
    d->toVisual(d->sw, d->xbuf);
    XPutImage(d->dpy, d->win, d->gc, d->ximg, 0, 0, 0, 0, d->w, d->h);
    XFlush(d->dpy);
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
const char* NativeWindow::rendererName() const { return d->gl ? "GLX" : "software"; }
int NativeWindow::width() const { return d->w; }
int NativeWindow::height() const { return d->h; }
std::vector<std::string> NativeWindow::takeOpenRequests() { return {}; }  // only macOS sends files
float NativeWindow::displayScale() const { return 0.f; }  // X11 gives no usable scale

void NativeWindow::readFrame(int& w, int& h, std::vector<uint8_t>& rgb) {
    w = d->w;
    h = d->h;
    if (d->gl) platform::glReadFrame(d->w, d->h, d->lastDraw, d->lastClear, rgb);
    else platform::swReadFrame(d->sw, d->w, d->h, rgb);
}
