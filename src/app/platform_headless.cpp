// The headless backend (platform_window.h): no display, no window system and
// no OpenGL. Each frame is drawn by the software rasterizer into memory, so
// that --screenshot and --save-session work on a computer without a display
// (a server, CI, a container) with no X server or Xvfb.
#include <cfloat>
#include <chrono>
#include <condition_variable>
#include <mutex>

#include "app/platform_gl.h"
#include "app/platform_window.h"
#include "app/sw_renderer.h"

struct HeadlessWindow::Impl {
    int w = 0, h = 0;
    SwRenderer sw;
    SwTexture fontTex;
    std::string clip;  // the clipboard: in this process only
    std::mutex mu;
    std::condition_variable cv;
    bool woken = false;
    std::chrono::steady_clock::time_point last = std::chrono::steady_clock::now();
};

HeadlessWindow::HeadlessWindow() : d(new Impl) {}
HeadlessWindow::~HeadlessWindow() = default;

bool HeadlessWindow::create(const char*, int w, int h, bool, std::string& err) {
    if (w <= 0 || h <= 0) {
        err = "the headless window needs a size larger than 0";
        return false;
    }
    d->w = w;
    d->h = h;
    d->sw.resize(w, h);

    ImGuiIO& io = ImGui::GetIO();
    io.BackendPlatformName = "wvt_headless";
    io.BackendRendererName = "wvt_software";
    // As the X11 and Win32 windows: the same keys and the same layout on each platform.
    io.ConfigMacOSXBehaviors = false;
    io.AddFocusEvent(true);
    io.AddMousePosEvent(-FLT_MAX, -FLT_MAX);  // no mouse: no hover highlights in the screenshots
    ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
    pio.Platform_ClipboardUserData = d.get();
    pio.Platform_GetClipboardTextFn = [](ImGuiContext*) -> const char* {
        return ((Impl*)ImGui::GetPlatformIO().Platform_ClipboardUserData)->clip.c_str();
    };
    pio.Platform_SetClipboardTextFn = [](ImGuiContext*, const char* text) {
        ((Impl*)ImGui::GetPlatformIO().Platform_ClipboardUserData)->clip = text ? text : "";
    };
    rebuildFonts();
    return true;
}

void HeadlessWindow::setTitle(const std::string&) {}

bool HeadlessWindow::pumpEvents(double timeoutSec) {
    // No events: wait for a wake() from a worker, or for the time limit.
    std::unique_lock<std::mutex> lk(d->mu);
    if (timeoutSec > 0 && !d->woken)
        d->cv.wait_for(lk, std::chrono::duration<double>(timeoutSec), [&] { return d->woken; });
    d->woken = false;
    return true;
}

void HeadlessWindow::wake() {
    {
        std::lock_guard<std::mutex> lk(d->mu);
        d->woken = true;
    }
    d->cv.notify_one();
}

void HeadlessWindow::newFrame() {
    ImGuiIO& io = ImGui::GetIO();
    io.DisplaySize = ImVec2((float)d->w, (float)d->h);
    io.DisplayFramebufferScale = ImVec2(1, 1);
    auto now = std::chrono::steady_clock::now();
    float dt = std::chrono::duration<float>(now - d->last).count();
    io.DeltaTime = dt > 0 ? dt : 1.f / 60.f;
    d->last = now;
}

void HeadlessWindow::render(ImDrawData* dd, const ImVec4& c) {
    uint32_t cc = (uint32_t)(c.x * 255) | ((uint32_t)(c.y * 255) << 8) | ((uint32_t)(c.z * 255) << 16) | 0xff000000u;
    d->sw.clear(cc);
    d->sw.render(dd);
}

void HeadlessWindow::rebuildFonts() {
    ImGuiIO& io = ImGui::GetIO();
    unsigned char* px;
    int w, h;
    io.Fonts->GetTexDataAsRGBA32(&px, &w, &h);
    d->fontTex.w = w;
    d->fontTex.h = h;
    d->fontTex.px.assign((const uint32_t*)px, (const uint32_t*)px + (size_t)w * h);
    io.Fonts->SetTexID((ImTextureID)(intptr_t)&d->fontTex);
}

ImTextureID HeadlessWindow::createTexture(int w, int h, const uint32_t* rgba) {
    return platform::swCreateTexture(w, h, rgba);
}

void HeadlessWindow::updateTexture(ImTextureID& id, int w, int h, const uint32_t* rgba) {
    if (!id) id = platform::swCreateTexture(w, h, rgba);
    else platform::swUpdateTexture(id, w, h, rgba);
}

void HeadlessWindow::destroyTexture(ImTextureID id) {
    if (id) platform::swDestroyTexture(id);
}

bool HeadlessWindow::usingGL() const { return false; }
const char* HeadlessWindow::rendererName() const { return "headless"; }
int HeadlessWindow::width() const { return d->w; }
int HeadlessWindow::height() const { return d->h; }

void HeadlessWindow::readFrame(int& w, int& h, std::vector<uint8_t>& rgb) {
    w = d->w;
    h = d->h;
    platform::swReadFrame(d->sw, d->w, d->h, rgb);
}
