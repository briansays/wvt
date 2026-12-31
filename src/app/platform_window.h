#pragma once
// The window + Dear ImGui platform glue (docs/design/windows-port-plan.md,
// docs/design/macos-native-plan.md). PlatformWindow selects a backend at run
// time:
//   NativeWindow    the window of the platform; one implementation for each:
//     platform_x11.cpp    Linux and macOS (XQuartz): Xlib, GLX, XPutImage
//     platform_win32.cpp  Windows: Win32, WGL, StretchDIBits
//     platform_cocoa.mm   macOS: Cocoa, NSOpenGL, a CGImage layer
//   HeadlessWindow  platform_headless.cpp: no display at all. It renders with
//                   the software rasterizer into memory, for --screenshot and
//                   --save-session on a computer without a display (--headless).
// The native windows render with OpenGL when available, otherwise with the
// software rasterizer (sw_renderer.h).
#include <cstdint>
#include <memory>
#include <string>
#include <vector>

#include "imgui.h"

// The functions that each backend gives. PlatformWindow documents them.
class WindowBackend {
public:
    virtual ~WindowBackend() = default;
    virtual bool create(const char* title, int w, int h, bool forceSoftware, std::string& err) = 0;
    virtual void setTitle(const std::string& title) = 0;
    virtual bool pumpEvents(double timeoutSec) = 0;
    virtual void newFrame() = 0;
    virtual void render(ImDrawData* dd, const ImVec4& clear) = 0;
    virtual void wake() = 0;
    virtual ImTextureID createTexture(int w, int h, const uint32_t* rgba) = 0;
    virtual void updateTexture(ImTextureID& id, int w, int h, const uint32_t* rgba) = 0;
    virtual void destroyTexture(ImTextureID id) = 0;
    virtual void rebuildFonts() = 0;
    virtual bool usingGL() const = 0;
    virtual const char* rendererName() const = 0;
    virtual void readFrame(int& w, int& h, std::vector<uint8_t>& rgb) = 0;
    virtual int width() const = 0;
    virtual int height() const = 0;
    // The files that the system asked wvt to open since the last call (macOS:
    // Finder's Open With, a drop on the Dock icon). Empty elsewhere.
    virtual std::vector<std::string> takeOpenRequests() { return {}; }
    // The scale of the display that the window is on now (macOS: 2 on a
    // Retina display, 1 on others). 0: the backend does not follow it.
    virtual float displayScale() const { return 0.f; }
    // More native windows, for the tool panes (issue #190). False: the backend
    // cannot make them, and the panes stay inside the main window.
    virtual bool enablePaneWindows() { return false; }
    // Draws the native windows of the panes, after render().
    virtual void renderPaneWindows() {}
    // As readFrame(), for the window of a pane.
    virtual void readPane(ImGuiViewport*, int& w, int& h, std::vector<uint8_t>& rgb) {
        w = h = 0;
        rgb.clear();
    }
};

// The window of the platform (platform_x11.cpp or platform_win32.cpp).
class NativeWindow final : public WindowBackend {
public:
    NativeWindow();
    ~NativeWindow() override;
    NativeWindow(const NativeWindow&) = delete;
    NativeWindow& operator=(const NativeWindow&) = delete;

    bool create(const char* title, int w, int h, bool forceSoftware, std::string& err) override;
    void setTitle(const std::string& title) override;
    bool pumpEvents(double timeoutSec) override;
    void newFrame() override;
    void render(ImDrawData* dd, const ImVec4& clear) override;
    void wake() override;
    ImTextureID createTexture(int w, int h, const uint32_t* rgba) override;
    void updateTexture(ImTextureID& id, int w, int h, const uint32_t* rgba) override;
    void destroyTexture(ImTextureID id) override;
    void rebuildFonts() override;
    bool usingGL() const override;
    const char* rendererName() const override;
    void readFrame(int& w, int& h, std::vector<uint8_t>& rgb) override;
    int width() const override;
    int height() const override;
    std::vector<std::string> takeOpenRequests() override;
    float displayScale() const override;
    bool enablePaneWindows() override;
    void renderPaneWindows() override;
    void readPane(ImGuiViewport* vp, int& w, int& h, std::vector<uint8_t>& rgb) override;

    // The UI scale of the display, before a window exists: the Windows DPI
    // setting, the Retina backing scale on macOS (Cocoa), 1 on X11.
    static float systemScale();
    struct Impl;

private:
    std::unique_ptr<Impl> d;
};

// No display: the software renderer into memory (platform_headless.cpp).
class HeadlessWindow final : public WindowBackend {
public:
    HeadlessWindow();
    ~HeadlessWindow() override;
    HeadlessWindow(const HeadlessWindow&) = delete;
    HeadlessWindow& operator=(const HeadlessWindow&) = delete;

    bool create(const char* title, int w, int h, bool forceSoftware, std::string& err) override;
    void setTitle(const std::string& title) override;
    bool pumpEvents(double timeoutSec) override;
    void newFrame() override;
    void render(ImDrawData* dd, const ImVec4& clear) override;
    void wake() override;
    ImTextureID createTexture(int w, int h, const uint32_t* rgba) override;
    void updateTexture(ImTextureID& id, int w, int h, const uint32_t* rgba) override;
    void destroyTexture(ImTextureID id) override;
    void rebuildFonts() override;
    bool usingGL() const override;
    const char* rendererName() const override;
    void readFrame(int& w, int& h, std::vector<uint8_t>& rgb) override;
    int width() const override;
    int height() const override;

private:
    struct Impl;
    std::unique_ptr<Impl> d;
};

class PlatformWindow {
public:
    PlatformWindow();
    ~PlatformWindow();
    PlatformWindow(const PlatformWindow&) = delete;
    PlatformWindow& operator=(const PlatformWindow&) = delete;

    // headless: no display (HeadlessWindow); else the native window.
    bool create(const char* title, int w, int h, bool forceSoftware, std::string& err, bool headless = false);
    void setTitle(const std::string& title);
    // Blocks up to timeout seconds for window events or a wake(); then feeds all
    // pending events to ImGui. Returns false when the window was closed.
    bool pumpEvents(double timeoutSec);
    void newFrame();
    void render(ImDrawData* dd, const ImVec4& clear);
    // Thread-safe: makes pumpEvents() return promptly (e.g. a worker finished).
    void wake();

    ImTextureID createTexture(int w, int h, const uint32_t* rgba);
    void updateTexture(ImTextureID& id, int w, int h, const uint32_t* rgba);
    void destroyTexture(ImTextureID id);
    void rebuildFonts();  // after changing the font atlas

    bool usingGL() const;
    // "GLX", "WGL", "software" or "headless", for the status bar and the log.
    const char* rendererName() const;
    bool headless() const;
    bool screenshot(const std::string& path);  // writes a binary PPM
    // The last rendered frame as RGB, top row first (3 bytes per pixel).
    void readFrame(int& w, int& h, std::vector<uint8_t>& rgb);
    int width() const;
    int height() const;
    // The files that the system asked wvt to open (macOS Finder and Dock).
    std::vector<std::string> takeOpenRequests();
    // The scale of the display that the window is on now; 0 when the backend
    // does not follow it. main.cpp scales the UI when it changes.
    float displayScale() const;

    // Each tool pane gets a native window (issue #190). Call it after create()
    // and before the first frame. Without it, or when the backend cannot do it,
    // the panes are inside the main window.
    void enablePaneWindows();
    bool paneWindows() const { return panes_; }
    // The last frame of the window that `viewport` names: a pane, or the main
    // window. False: there is no such window now.
    bool readViewport(ImGuiID viewport, int& w, int& h, std::vector<uint8_t>& rgb);

private:
    std::unique_ptr<WindowBackend> b_;
    bool headless_ = false;
    bool panes_ = false;
};
