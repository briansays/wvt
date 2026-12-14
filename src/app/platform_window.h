#pragma once
// The native window + Dear ImGui platform glue (docs/design/windows-port-plan.md).
// One implementation for each platform:
//   platform_x11.cpp    Linux and macOS (XQuartz): Xlib, GLX, XPutImage
//   platform_win32.cpp  Windows: Win32, WGL, StretchDIBits
// Each renders with OpenGL when available, otherwise with the software
// rasterizer (sw_renderer.h).
#include <cstdint>
#include <memory>
#include <string>
#include <vector>

#include "imgui.h"

class PlatformWindow {
public:
    PlatformWindow();
    ~PlatformWindow();
    PlatformWindow(const PlatformWindow&) = delete;
    PlatformWindow& operator=(const PlatformWindow&) = delete;

    bool create(const char* title, int w, int h, bool forceSoftware, std::string& err);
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
    // "GLX", "WGL" or "software", for the status bar and the log.
    const char* rendererName() const;
    bool screenshot(const std::string& path);  // writes a binary PPM
    // The last rendered frame as RGB, top row first (3 bytes per pixel).
    void readFrame(int& w, int& h, std::vector<uint8_t>& rgb);
    int width() const;
    int height() const;

private:
    struct Impl;
    std::unique_ptr<Impl> d;
};
