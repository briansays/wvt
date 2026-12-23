// The Win32 window (docs/design/windows-port-plan.md, 6.1): the Windows
// implementation of platform_window.h. It does for Windows what
// platform_x11.cpp does for X11: a window, the input for Dear ImGui, the
// clipboard, the cursors, OpenGL through WGL, and the software renderer with
// StretchDIBits when OpenGL cannot start.
//
// wvt does not use imgui_impl_win32.cpp: wvt needs pumpEvents(timeout) and a
// wake() that other threads call, and the same key rules as the X11 window.
#include "app/platform_window.h"

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <windowsx.h>  // GET_X_LPARAM
#include <GL/gl.h>

#include <algorithm>
#include <cfloat>
#include <chrono>
#include <cmath>
#include <cstring>
#include <string>
#include <vector>

#include "app/platform_gl.h"
#include "app/sw_renderer.h"
#include "common/log.h"
#include "common/os.h"
#include "imgui_impl_opengl2.h"

#ifndef WM_DPICHANGED
#define WM_DPICHANGED 0x02E0
#endif

namespace {

// IDC_* and IDI_* are narrow resource names when UNICODE is not defined (wvt
// does not define it). The wide functions need the same number as LPCWSTR.
inline LPCWSTR sysRes(LPCSTR id) { return MAKEINTRESOURCEW((WORD)(ULONG_PTR)id); }

const wchar_t* kClassName = L"wvt_window";

// The key of a WM_KEYDOWN / WM_KEYUP message. The left and right modifier
// keys come from the scan code and the extended-key flag.
ImGuiKey mapKey(WPARAM vk, LPARAM lp) {
    const bool extended = (HIWORD(lp) & KF_EXTENDED) != 0;
    if (vk >= '0' && vk <= '9') return (ImGuiKey)(ImGuiKey_0 + (vk - '0'));
    if (vk >= 'A' && vk <= 'Z') return (ImGuiKey)(ImGuiKey_A + (vk - 'A'));
    if (vk >= VK_F1 && vk <= VK_F24) return (ImGuiKey)(ImGuiKey_F1 + (vk - VK_F1));
    if (vk >= VK_NUMPAD0 && vk <= VK_NUMPAD9) return (ImGuiKey)(ImGuiKey_Keypad0 + (vk - VK_NUMPAD0));
    switch (vk) {
        case VK_TAB: return ImGuiKey_Tab;
        case VK_LEFT: return ImGuiKey_LeftArrow;
        case VK_RIGHT: return ImGuiKey_RightArrow;
        case VK_UP: return ImGuiKey_UpArrow;
        case VK_DOWN: return ImGuiKey_DownArrow;
        case VK_PRIOR: return ImGuiKey_PageUp;
        case VK_NEXT: return ImGuiKey_PageDown;
        case VK_HOME: return ImGuiKey_Home;
        case VK_END: return ImGuiKey_End;
        case VK_INSERT: return ImGuiKey_Insert;
        case VK_DELETE: return ImGuiKey_Delete;
        case VK_BACK: return ImGuiKey_Backspace;
        case VK_SPACE: return ImGuiKey_Space;
        case VK_RETURN: return extended ? ImGuiKey_KeypadEnter : ImGuiKey_Enter;
        case VK_ESCAPE: return ImGuiKey_Escape;
        case VK_OEM_7: return ImGuiKey_Apostrophe;
        case VK_OEM_COMMA: return ImGuiKey_Comma;
        case VK_OEM_MINUS: return ImGuiKey_Minus;
        case VK_OEM_PERIOD: return ImGuiKey_Period;
        case VK_OEM_2: return ImGuiKey_Slash;
        case VK_OEM_1: return ImGuiKey_Semicolon;
        case VK_OEM_PLUS: return ImGuiKey_Equal;
        case VK_OEM_4: return ImGuiKey_LeftBracket;
        case VK_OEM_5: return ImGuiKey_Backslash;
        case VK_OEM_6: return ImGuiKey_RightBracket;
        case VK_OEM_3: return ImGuiKey_GraveAccent;
        case VK_CAPITAL: return ImGuiKey_CapsLock;
        case VK_SCROLL: return ImGuiKey_ScrollLock;
        case VK_NUMLOCK: return ImGuiKey_NumLock;
        case VK_SNAPSHOT: return ImGuiKey_PrintScreen;
        case VK_PAUSE: return ImGuiKey_Pause;
        case VK_DECIMAL: return ImGuiKey_KeypadDecimal;
        case VK_DIVIDE: return ImGuiKey_KeypadDivide;
        case VK_MULTIPLY: return ImGuiKey_KeypadMultiply;
        case VK_SUBTRACT: return ImGuiKey_KeypadSubtract;
        case VK_ADD: return ImGuiKey_KeypadAdd;
        case VK_SHIFT: {
            const UINT sc = (lp >> 16) & 0xff;
            return MapVirtualKeyW(sc, MAPVK_VSC_TO_VK_EX) == VK_RSHIFT ? ImGuiKey_RightShift : ImGuiKey_LeftShift;
        }
        case VK_CONTROL: return extended ? ImGuiKey_RightCtrl : ImGuiKey_LeftCtrl;
        case VK_MENU: return extended ? ImGuiKey_RightAlt : ImGuiKey_LeftAlt;
        case VK_LSHIFT: return ImGuiKey_LeftShift;
        case VK_RSHIFT: return ImGuiKey_RightShift;
        case VK_LCONTROL: return ImGuiKey_LeftCtrl;
        case VK_RCONTROL: return ImGuiKey_RightCtrl;
        case VK_LMENU: return ImGuiKey_LeftAlt;
        case VK_RMENU: return ImGuiKey_RightAlt;
        case VK_LWIN: return ImGuiKey_LeftSuper;
        case VK_RWIN: return ImGuiKey_RightSuper;
        case VK_APPS: return ImGuiKey_Menu;
        default: return ImGuiKey_None;
    }
}

bool keyDown(int vk) { return (GetKeyState(vk) & 0x8000) != 0; }

// "\r\n" -> "\n" (the clipboard of Windows has CR LF line ends).
std::string fromCrLf(const std::string& s) {
    std::string o;
    o.reserve(s.size());
    for (size_t i = 0; i < s.size(); ++i)
        if (!(s[i] == '\r' && i + 1 < s.size() && s[i + 1] == '\n')) o += s[i];
    return o;
}

std::string toCrLf(const std::string& s) {
    std::string o;
    o.reserve(s.size() + 16);
    for (size_t i = 0; i < s.size(); ++i) {
        if (s[i] == '\n' && (i == 0 || s[i - 1] != '\r')) o += '\r';
        o += s[i];
    }
    return o;
}

// The clipboard can be open in another program for a short time: try again.
bool openClipboard(HWND hwnd) {
    for (int i = 0; i < 10; ++i) {
        if (OpenClipboard(hwnd)) return true;
        Sleep(5);
    }
    return false;
}

}  // namespace

struct NativeWindow::Impl {
    HWND hwnd = nullptr;
    HDC hdc = nullptr;
    HGLRC glrc = nullptr;
    bool gl = false;
    bool closed = false;
    HANDLE wakeEvent = nullptr;
    int w = 0, h = 0;
    // The last frame, for readFrame() (as in platform_x11.cpp).
    ImDrawData* lastDraw = nullptr;
    ImVec4 lastClear;
    SwRenderer sw;
    SwTexture fontTex;
    std::vector<uint32_t> bgra;  // the software frame in the byte order of a DIB
    BITMAPINFO bmi{};
    std::string clipIn;
    bool mouseTracked = false;
    int buttonsDown = 0;
    ImGuiMouseCursor cursor = ImGuiMouseCursor_COUNT;
    std::chrono::steady_clock::time_point last = std::chrono::steady_clock::now();

    void resizeSoftware() {
        if (gl || w <= 0 || h <= 0) return;
        sw.resize(w, h);
        bgra.assign((size_t)w * h, 0);
        bmi = {};
        bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;  // top row first
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
    }

    void mods() {
        ImGuiIO& io = ImGui::GetIO();
        io.AddKeyEvent(ImGuiMod_Ctrl, keyDown(VK_CONTROL));
        io.AddKeyEvent(ImGuiMod_Shift, keyDown(VK_SHIFT));
        io.AddKeyEvent(ImGuiMod_Alt, keyDown(VK_MENU));
        io.AddKeyEvent(ImGuiMod_Super, keyDown(VK_LWIN) || keyDown(VK_RWIN));
    }

    void updateCursor() {
        const ImGuiMouseCursor c = ImGui::GetIO().MouseDrawCursor ? ImGuiMouseCursor_None : ImGui::GetMouseCursor();
        LPCWSTR id = sysRes(IDC_ARROW);
        switch (c) {
            case ImGuiMouseCursor_None: SetCursor(nullptr); return;
            case ImGuiMouseCursor_TextInput: id = sysRes(IDC_IBEAM); break;
            case ImGuiMouseCursor_ResizeAll: id = sysRes(IDC_SIZEALL); break;
            case ImGuiMouseCursor_ResizeEW: id = sysRes(IDC_SIZEWE); break;
            case ImGuiMouseCursor_ResizeNS: id = sysRes(IDC_SIZENS); break;
            case ImGuiMouseCursor_ResizeNESW: id = sysRes(IDC_SIZENESW); break;
            case ImGuiMouseCursor_ResizeNWSE: id = sysRes(IDC_SIZENWSE); break;
            case ImGuiMouseCursor_Hand: id = sysRes(IDC_HAND); break;
            case ImGuiMouseCursor_NotAllowed: id = sysRes(IDC_NO); break;
            default: break;
        }
        SetCursor(LoadCursorW(nullptr, id));
        cursor = c;
    }

    void button(int b, bool down) {
        ImGuiIO& io = ImGui::GetIO();
        mods();
        if (down) {
            if (buttonsDown == 0 && GetCapture() == nullptr) SetCapture(hwnd);
            buttonsDown |= 1 << b;
        } else {
            buttonsDown &= ~(1 << b);
            if (buttonsDown == 0 && GetCapture() == hwnd) ReleaseCapture();
        }
        io.AddMouseButtonEvent(b, down);
    }

    const char* getClipboard() {
        clipIn.clear();
        if (!openClipboard(hwnd)) return clipIn.c_str();
        if (HANDLE hData = GetClipboardData(CF_UNICODETEXT)) {
            if (const auto* wtext = static_cast<const wchar_t*>(GlobalLock(hData))) {
                clipIn = fromCrLf(os::narrow(wtext));
                GlobalUnlock(hData);
            }
        }
        CloseClipboard();
        return clipIn.c_str();
    }

    void setClipboard(const char* s) {
        const std::wstring wide = os::widen(toCrLf(s ? s : ""));
        if (!openClipboard(hwnd)) {
            LOG_WARN("win32", "could not open the clipboard");
            return;
        }
        EmptyClipboard();
        const size_t bytes = (wide.size() + 1) * sizeof(wchar_t);
        if (HGLOBAL mem = GlobalAlloc(GMEM_MOVEABLE, bytes)) {
            if (void* p = GlobalLock(mem)) {
                memcpy(p, wide.c_str(), bytes);
                GlobalUnlock(mem);
                if (!SetClipboardData(CF_UNICODETEXT, mem)) GlobalFree(mem);  // else Windows owns it
            } else {
                GlobalFree(mem);
            }
        }
        CloseClipboard();
    }

    LRESULT handle(UINT msg, WPARAM wp, LPARAM lp) {
        if (!ImGui::GetCurrentContext()) return DefWindowProcW(hwnd, msg, wp, lp);
        ImGuiIO& io = ImGui::GetIO();
        switch (msg) {
            case WM_CLOSE:
                closed = true;  // the main loop ends; the destructor destroys the window
                return 0;
            case WM_ERASEBKGND: return 1;  // wvt draws each pixel
            case WM_PAINT: {
                PAINTSTRUCT ps;
                BeginPaint(hwnd, &ps);
                EndPaint(hwnd, &ps);
                SetEvent(wakeEvent);  // draw a new frame now
                return 0;
            }
            case WM_SIZE:
                if (wp != SIZE_MINIMIZED && LOWORD(lp) > 0 && HIWORD(lp) > 0) {
                    w = LOWORD(lp);
                    h = HIWORD(lp);
                    resizeSoftware();
                }
                return 0;
            case WM_DPICHANGED: {
                // The window moved to a display with a different scale. Use the
                // size that Windows suggests; the font scale stays (--scale).
                const RECT* r = reinterpret_cast<const RECT*>(lp);
                SetWindowPos(hwnd, nullptr, r->left, r->top, r->right - r->left, r->bottom - r->top,
                             SWP_NOZORDER | SWP_NOACTIVATE);
                return 0;
            }
            case WM_SETFOCUS: io.AddFocusEvent(true); return 0;
            case WM_KILLFOCUS: io.AddFocusEvent(false); return 0;
            case WM_SETCURSOR:
                if (LOWORD(lp) == HTCLIENT) {
                    updateCursor();
                    return TRUE;
                }
                break;
            case WM_MOUSEMOVE:
                if (!mouseTracked) {
                    TRACKMOUSEEVENT tme{sizeof tme, TME_LEAVE, hwnd, 0};
                    mouseTracked = TrackMouseEvent(&tme) != 0;
                }
                mods();
                io.AddMousePosEvent((float)GET_X_LPARAM(lp), (float)GET_Y_LPARAM(lp));
                return 0;
            case WM_MOUSELEAVE:
                mouseTracked = false;
                io.AddMousePosEvent(-FLT_MAX, -FLT_MAX);
                return 0;
            case WM_LBUTTONDOWN: button(0, true); return 0;
            case WM_LBUTTONUP: button(0, false); return 0;
            case WM_RBUTTONDOWN: button(1, true); return 0;
            case WM_RBUTTONUP: button(1, false); return 0;
            case WM_MBUTTONDOWN: button(2, true); return 0;
            case WM_MBUTTONUP: button(2, false); return 0;
            case WM_XBUTTONDOWN: button(GET_XBUTTON_WPARAM(wp) == XBUTTON1 ? 3 : 4, true); return TRUE;
            case WM_XBUTTONUP: button(GET_XBUTTON_WPARAM(wp) == XBUTTON1 ? 3 : 4, false); return TRUE;
            case WM_CAPTURECHANGED:
                buttonsDown = 0;
                return 0;
            case WM_MOUSEWHEEL:
                mods();
                io.AddMouseWheelEvent(0, (float)GET_WHEEL_DELTA_WPARAM(wp) / (float)WHEEL_DELTA);
                return 0;
            case WM_MOUSEHWHEEL:
                mods();
                io.AddMouseWheelEvent(-(float)GET_WHEEL_DELTA_WPARAM(wp) / (float)WHEEL_DELTA, 0);
                return 0;
            case WM_KEYDOWN:
            case WM_KEYUP:
            case WM_SYSKEYDOWN:
            case WM_SYSKEYUP: {
                const bool down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                mods();
                if (const ImGuiKey k = mapKey(wp, lp); k != ImGuiKey_None) io.AddKeyEvent(k, down);
                // Windows sends no key up for Print Screen.
                if (wp == VK_SNAPSHOT && down) io.AddKeyEvent(ImGuiKey_PrintScreen, false);
                // Alt+F4 still closes the window.
                if (msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP) break;
                return 0;
            }
            case WM_CHAR:
                // Control characters (Ctrl+letter, Backspace, Enter) come as keys.
                if (wp >= 32 && wp != 127) io.AddInputCharacterUTF16((unsigned short)wp);
                return 0;
            case WM_SYSCOMMAND:
                // Alt alone opens the window menu and takes the next key: not wanted.
                if ((wp & 0xfff0) == SC_KEYMENU) return 0;
                break;
            default: break;
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }

    static LRESULT CALLBACK wndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
        if (msg == WM_NCCREATE) {
            auto* cs = reinterpret_cast<CREATESTRUCTW*>(lp);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (LONG_PTR)cs->lpCreateParams);
            static_cast<Impl*>(cs->lpCreateParams)->hwnd = hwnd;
        }
        auto* self = reinterpret_cast<Impl*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        return self ? self->handle(msg, wp, lp) : DefWindowProcW(hwnd, msg, wp, lp);
    }

    bool startGL(std::string& why) {
        PIXELFORMATDESCRIPTOR pfd{};
        pfd.nSize = sizeof pfd;
        pfd.nVersion = 1;
        pfd.dwFlags = PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER;
        pfd.iPixelType = PFD_TYPE_RGBA;
        pfd.cColorBits = 32;
        pfd.cAlphaBits = 8;
        pfd.iLayerType = PFD_MAIN_PLANE;
        const int pf = ChoosePixelFormat(hdc, &pfd);
        if (!pf || !SetPixelFormat(hdc, pf, &pfd)) {
            why = "no OpenGL pixel format";
            return false;
        }
        glrc = wglCreateContext(hdc);
        if (!glrc || !wglMakeCurrent(hdc, glrc)) {
            why = "wglCreateContext failed";
            if (glrc) wglDeleteContext(glrc);
            glrc = nullptr;
            return false;
        }
        const char* renderer = (const char*)glGetString(GL_RENDERER);
        const char* version = (const char*)glGetString(GL_VERSION);
        LOG_INFO("win32", "OpenGL %s, %s", version ? version : "?", renderer ? renderer : "?");
        return true;
    }
};

NativeWindow::NativeWindow() : d(new Impl) {}

// The display scale (125 %, 150 % ...) of Windows.
float NativeWindow::systemScale() { return os::displayScale(); }

NativeWindow::~NativeWindow() {
    if (d->gl) {
        ImGui_ImplOpenGL2_Shutdown();
        wglMakeCurrent(nullptr, nullptr);
    }
    if (d->glrc) wglDeleteContext(d->glrc);
    if (d->hwnd) {
        if (d->hdc) ReleaseDC(d->hwnd, d->hdc);
        SetWindowLongPtrW(d->hwnd, GWLP_USERDATA, 0);
        DestroyWindow(d->hwnd);
    }
    if (d->wakeEvent) CloseHandle(d->wakeEvent);
}

bool NativeWindow::create(const char* title, int w, int h, bool forceSoftware, std::string& err) {
    const HINSTANCE inst = GetModuleHandleW(nullptr);
    static bool registered = false;
    if (!registered) {
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof wc;
        wc.style = CS_OWNDC;  // one DC for the life of the window (WGL needs it)
        wc.lpfnWndProc = Impl::wndProc;
        wc.hInstance = inst;
        wc.hIcon = LoadIconW(inst, MAKEINTRESOURCEW(1));  // rust/package/windows/wvt.rc
        if (!wc.hIcon) wc.hIcon = LoadIconW(nullptr, sysRes(IDI_APPLICATION));
        wc.hCursor = LoadCursorW(nullptr, sysRes(IDC_ARROW));
        wc.lpszClassName = kClassName;
        if (!RegisterClassExW(&wc)) {
            err = "RegisterClassEx failed (error " + std::to_string(GetLastError()) + ")";
            return false;
        }
        registered = true;
    }
    if (!d->wakeEvent) d->wakeEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);  // auto-reset

    // The outer size for a client area of w x h, not larger than the work area.
    const DWORD style = WS_OVERLAPPEDWINDOW;
    RECT work{0, 0, 1920, 1080};
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &work, 0);
    RECT r{0, 0, w, h};
    AdjustWindowRectEx(&r, style, FALSE, 0);
    const int ow = std::min<int>(r.right - r.left, work.right - work.left);
    const int oh = std::min<int>(r.bottom - r.top, work.bottom - work.top);
    d->closed = false;
    d->hwnd = CreateWindowExW(0, kClassName, os::widen(title).c_str(), style, CW_USEDEFAULT, CW_USEDEFAULT, ow, oh,
                              nullptr, nullptr, inst, d.get());
    if (!d->hwnd) {
        err = "CreateWindowEx failed (error " + std::to_string(GetLastError()) + ")";
        return false;
    }
    d->hdc = GetDC(d->hwnd);

    std::string why;
    if (!forceSoftware) {
        d->gl = d->startGL(why);
        if (!d->gl) {
            // A pixel format cannot change on a window: start again with a new
            // window for the software renderer.
            LOG_WARN("win32", "OpenGL did not start (%s): using the software renderer", why.c_str());
            ReleaseDC(d->hwnd, d->hdc);
            SetWindowLongPtrW(d->hwnd, GWLP_USERDATA, 0);
            DestroyWindow(d->hwnd);
            d->hwnd = nullptr;
            d->hdc = nullptr;
            return create(title, w, h, true, err);
        }
    }

    RECT cr;
    GetClientRect(d->hwnd, &cr);
    d->w = std::max<int>(1, cr.right - cr.left);
    d->h = std::max<int>(1, cr.bottom - cr.top);
    d->resizeSoftware();

    ImGuiIO& io = ImGui::GetIO();
    io.BackendPlatformName = "wvt_win32";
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

    ShowWindow(d->hwnd, SW_SHOWNORMAL);
    UpdateWindow(d->hwnd);
    SetForegroundWindow(d->hwnd);
    return true;
}

void NativeWindow::setTitle(const std::string& title) {
    if (d->hwnd) SetWindowTextW(d->hwnd, os::widen(title).c_str());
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
    MSG msg;
    if (timeoutSec > 0 && !PeekMessageW(&msg, nullptr, 0, 0, PM_NOREMOVE)) {
        const DWORD ms = (DWORD)std::ceil(timeoutSec * 1000.0);
        // MWMO_INPUTAVAILABLE: also return for input that is in the queue but
        // that an earlier PeekMessage saw.
        MsgWaitForMultipleObjectsEx(1, &d->wakeEvent, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    }
    while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
        if (msg.message == WM_QUIT) d->closed = true;
        TranslateMessage(&msg);  // WM_KEYDOWN -> WM_CHAR
        DispatchMessageW(&msg);
    }
    return !d->closed;
}

void NativeWindow::wake() {
    if (d->wakeEvent) SetEvent(d->wakeEvent);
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
    // The cursor of the last frame, if it changed and the mouse is in the window.
    if (d->mouseTracked && ImGui::GetMouseCursor() != d->cursor) d->updateCursor();
    if (d->gl) ImGui_ImplOpenGL2_NewFrame();
}

void NativeWindow::render(ImDrawData* dd, const ImVec4& c) {
    if (d->gl) {
        platform::glDrawFrame(d->w, d->h, dd, c);
        SwapBuffers(d->hdc);
        d->lastDraw = dd;
        d->lastClear = c;
        return;
    }
    if (d->bgra.size() != (size_t)d->w * d->h) d->resizeSoftware();
    uint32_t cc = (uint32_t)(c.x * 255) | ((uint32_t)(c.y * 255) << 8) | ((uint32_t)(c.z * 255) << 16) | 0xff000000u;
    d->sw.clear(cc);
    d->sw.render(dd);
    // RGBA with R in the low byte -> BGRA (a DIB has B in the low byte).
    const uint32_t* src = d->sw.pixels();
    const size_t n = (size_t)d->w * d->h;
    for (size_t i = 0; i < n; ++i) {
        const uint32_t p = src[i];
        d->bgra[i] = ((p & 0xff) << 16) | (p & 0xff00) | ((p >> 16) & 0xff);
    }
    StretchDIBits(d->hdc, 0, 0, d->w, d->h, 0, 0, d->w, d->h, d->bgra.data(), &d->bmi, DIB_RGB_COLORS, SRCCOPY);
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
const char* NativeWindow::rendererName() const { return d->gl ? "WGL" : "software"; }
int NativeWindow::width() const { return d->w; }
int NativeWindow::height() const { return d->h; }
std::vector<std::string> NativeWindow::takeOpenRequests() { return {}; }  // only macOS sends files
// Not followed yet: after WM_DPICHANGED the UI keeps its scale.
float NativeWindow::displayScale() const { return 0.f; }

void NativeWindow::readFrame(int& w, int& h, std::vector<uint8_t>& rgb) {
    w = d->w;
    h = d->h;
    if (d->gl) platform::glReadFrame(d->w, d->h, d->lastDraw, d->lastClear, rgb);
    else platform::swReadFrame(d->sw, d->w, d->h, rgb);
}
