// pane_check on Windows. Windows says at once that the pointer left a window that
// it is not in, so this one moves the pointer, and puts it back at the end.
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <string>

#include "common/os.h"
#include "pane_check_os.h"

static POINT g_before{};
static HWND win(OsWindow w) { return reinterpret_cast<HWND>(w); }

bool osStart() { return GetCursorPos(&g_before) != 0; }
void osEnd() { SetCursorPos(g_before.x, g_before.y); }

namespace {
struct Search {
    std::wstring title;
    HWND a = nullptr, b = nullptr, found = nullptr;
    int others = 0;
};
BOOL CALLBACK look(HWND h, LPARAM lp) {
    auto* s = reinterpret_cast<Search*>(lp);
    wchar_t cls[32] = {}, name[128] = {};
    GetClassNameW(h, cls, 32);
    if (!IsWindowVisible(h) || std::wstring(cls).rfind(L"wvt_", 0) != 0) return TRUE;
    GetWindowTextW(h, name, 128);
    if (s->title == name) s->found = h;
    s->others += h != s->a && h != s->b;
    return TRUE;
}
}  // namespace

OsWindow osFind(const char* title) {
    Search s;
    s.title = os::widen(title);
    EnumThreadWindows(GetCurrentThreadId(), look, reinterpret_cast<LPARAM>(&s));
    return reinterpret_cast<OsWindow>(s.found);
}

bool osHasTitleBar(OsWindow w) { return (GetWindowLongPtrW(win(w), GWL_STYLE) & WS_CAPTION) == WS_CAPTION; }

OsRect osContents(OsWindow w) {
    POINT p{0, 0};
    RECT c{};
    ClientToScreen(win(w), &p);
    GetClientRect(win(w), &c);
    return {(double)p.x, (double)p.y, (double)c.right, (double)c.bottom};
}

void osMouse(OsWindow w, OsMouse what, double x, double y) {
    POINT p{(LONG)x, (LONG)y};
    if (what == OsMouse::Move) SetCursorPos(p.x, p.y);
    ScreenToClient(win(w), &p);
    const UINT msg = what == OsMouse::Move ? WM_MOUSEMOVE : what == OsMouse::Down ? WM_LBUTTONDOWN : WM_LBUTTONUP;
    PostMessageW(win(w), msg, what == OsMouse::Down ? MK_LBUTTON : 0, MAKELPARAM(p.x, p.y));
}

void osMoveBy(OsWindow w, double dx, double dy) {
    RECT r{};
    GetWindowRect(win(w), &r);
    SetWindowPos(win(w), nullptr, r.left + (int)dx, r.top + (int)dy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
}

void osResize(OsWindow w, double width, double height) {
    RECT r{}, c{};
    GetWindowRect(win(w), &r);
    GetClientRect(win(w), &c);
    SetWindowPos(win(w), nullptr, 0, 0, (int)width + (r.right - r.left) - c.right, (int)height + (r.bottom - r.top) - c.bottom,
                 SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
}

void osClose(OsWindow w) { PostMessageW(win(w), WM_CLOSE, 0, 0); }

int osPopups(OsWindow a, OsWindow b) {
    Search s;
    s.a = win(a);
    s.b = win(b);
    EnumThreadWindows(GetCurrentThreadId(), look, reinterpret_cast<LPARAM>(&s));
    return s.others;
}
