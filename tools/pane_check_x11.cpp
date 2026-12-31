// pane_check on X11 (Linux, and macOS with XQuartz). A second connection to the X
// server sends the events to the windows of the first: the pointer does not move.
// Without a window manager (Xvfb), a small one here takes its place.
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <unistd.h>

#include <atomic>
#include <cstring>
#include <functional>
#include <thread>

#include "pane_check_os.h"

static Display* g_dpy = nullptr;
static std::atomic<bool> g_stop{false};
static std::thread g_wm;

// The least that a window manager does: it shows the windows, puts them where
// they ask, and gives the focus to a new one.
static void manage(Display* dpy) {
    while (!g_stop) {
        while (XPending(dpy)) {
            XEvent e;
            XNextEvent(dpy, &e);
            if (e.type == MapRequest) {
                XMapRaised(dpy, e.xmaprequest.window);
                XSync(dpy, False);
                XSetInputFocus(dpy, e.xmaprequest.window, RevertToPointerRoot, CurrentTime);
            } else if (e.type == ConfigureRequest) {
                const XConfigureRequestEvent& c = e.xconfigurerequest;
                XWindowChanges w{c.x, c.y, c.width, c.height, c.border_width, c.above, c.detail};
                XConfigureWindow(dpy, c.window, (unsigned)c.value_mask, &w);
            }
        }
        XFlush(dpy);
        usleep(1000);
    }
    XCloseDisplay(dpy);
}

bool osStart() {
    XInitThreads();
    g_dpy = XOpenDisplay(nullptr);
    if (!g_dpy) return false;
    XWindowAttributes root;
    XGetWindowAttributes(g_dpy, DefaultRootWindow(g_dpy), &root);
    if (!(root.all_event_masks & SubstructureRedirectMask)) {
        Display* dpy = XOpenDisplay(nullptr);
        XSelectInput(dpy, DefaultRootWindow(dpy), SubstructureRedirectMask);
        XSync(dpy, False);
        g_wm = std::thread(manage, dpy);
    }
    return true;
}
void osEnd() {
    g_stop = true;
    if (g_wm.joinable()) g_wm.join();
    XCloseDisplay(g_dpy);
}

// The windows on the screen with the class of wvt, also in the frames of a window manager.
static void each(Window w, const std::function<void(Window, const XWindowAttributes&)>& fn) {
    XWindowAttributes a;
    if (!XGetWindowAttributes(g_dpy, w, &a)) return;
    XClassHint ch{};
    if (XGetClassHint(g_dpy, w, &ch)) {
        const bool ours = ch.res_class && !strcmp(ch.res_class, "Wvt");
        if (ch.res_name) XFree(ch.res_name);
        if (ch.res_class) XFree(ch.res_class);
        if (ours && a.map_state == IsViewable) fn(w, a);
    }
    Window root, parent, *kids = nullptr;
    unsigned n = 0;
    if (XQueryTree(g_dpy, w, &root, &parent, &kids, &n))
        for (unsigned i = 0; i < n; ++i) each(kids[i], fn);
    if (kids) XFree(kids);
}

OsWindow osFind(const char* title) {
    Window found = 0;
    each(DefaultRootWindow(g_dpy), [&](Window w, const XWindowAttributes&) {
        char* name = nullptr;
        if (XFetchName(g_dpy, w, &name) && name && !strcmp(name, title)) found = w;
        if (name) XFree(name);
    });
    return (OsWindow)found;
}

bool osHasTitleBar(OsWindow w) {  // the window manager, if there is one, gives it a title bar
    XWindowAttributes a;
    return XGetWindowAttributes(g_dpy, (Window)w, &a) && !a.override_redirect;
}

OsRect osContents(OsWindow w) {
    XWindowAttributes a{};
    int x = 0, y = 0;
    Window child;
    XGetWindowAttributes(g_dpy, (Window)w, &a);
    XTranslateCoordinates(g_dpy, (Window)w, DefaultRootWindow(g_dpy), 0, 0, &x, &y, &child);
    return {(double)x, (double)y, (double)a.width, (double)a.height};
}

void osMouse(OsWindow w, OsMouse what, double x, double y) {
    const OsRect c = osContents(w);
    XEvent e{};
    if (what == OsMouse::Move) {
        e.type = MotionNotify;
        e.xmotion.window = (Window)w;
        e.xmotion.x = (int)(x - c.x);
        e.xmotion.y = (int)(y - c.y);
        e.xmotion.x_root = (int)x;
        e.xmotion.y_root = (int)y;
    } else {
        e.type = what == OsMouse::Down ? ButtonPress : ButtonRelease;
        e.xbutton.window = (Window)w;
        e.xbutton.button = 1;
        e.xbutton.x = (int)(x - c.x);
        e.xbutton.y = (int)(y - c.y);
        e.xbutton.x_root = (int)x;
        e.xbutton.y_root = (int)y;
    }
    XSendEvent(g_dpy, (Window)w, False, 0, &e);  // mask 0: to the program that made the window
    XSync(g_dpy, False);
}

void osMoveBy(OsWindow w, double dx, double dy) {
    const OsRect c = osContents(w);
    XMoveWindow(g_dpy, (Window)w, (int)(c.x + dx), (int)(c.y + dy));
    XSync(g_dpy, False);
}

void osResize(OsWindow w, double width, double height) {
    XResizeWindow(g_dpy, (Window)w, (unsigned)width, (unsigned)height);
    XSync(g_dpy, False);
}

void osClose(OsWindow w) {
    XEvent e{};
    e.xclient.type = ClientMessage;
    e.xclient.window = (Window)w;
    e.xclient.message_type = XInternAtom(g_dpy, "WM_PROTOCOLS", False);
    e.xclient.format = 32;
    e.xclient.data.l[0] = (long)XInternAtom(g_dpy, "WM_DELETE_WINDOW", False);
    XSendEvent(g_dpy, (Window)w, False, 0, &e);
    XSync(g_dpy, False);
}

int osPopups(OsWindow a, OsWindow b) {
    int n = 0;
    each(DefaultRootWindow(g_dpy), [&](Window w, const XWindowAttributes&) { n += w != (Window)a && w != (Window)b; });
    return n;
}
