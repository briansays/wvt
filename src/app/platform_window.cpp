#include "app/platform_window.h"

#include "app/platform_gl.h"

PlatformWindow::PlatformWindow() = default;
PlatformWindow::~PlatformWindow() = default;

bool PlatformWindow::create(const char* title, int w, int h, bool forceSoftware, std::string& err, bool headless) {
    headless_ = headless;
    if (headless) b_ = std::make_unique<HeadlessWindow>();
    else b_ = std::make_unique<NativeWindow>();
    if (b_->create(title, w, h, forceSoftware, err)) return true;
    b_.reset();
    return false;
}

void PlatformWindow::setTitle(const std::string& title) {
    if (b_) b_->setTitle(title);
}
bool PlatformWindow::pumpEvents(double timeoutSec) { return b_->pumpEvents(timeoutSec); }
void PlatformWindow::newFrame() { b_->newFrame(); }
void PlatformWindow::render(ImDrawData* dd, const ImVec4& clear) {
    b_->render(dd, clear);
    if (panes_) b_->renderPaneWindows();
}
void PlatformWindow::enablePaneWindows() { panes_ = b_ && b_->enablePaneWindows(); }
bool PlatformWindow::readViewport(ImGuiID viewport, int& w, int& h, std::vector<uint8_t>& rgb) {
    ImGuiViewport* vp = ImGui::FindViewportByID(viewport);
    if (!vp || !vp->DrawData) return false;
    if (vp == ImGui::GetMainViewport()) b_->readFrame(w, h, rgb);
    else b_->readPane(vp, w, h, rgb);
    return w > 0 && h > 0;
}
void PlatformWindow::wake() {
    if (b_) b_->wake();
}
ImTextureID PlatformWindow::createTexture(int w, int h, const uint32_t* rgba) { return b_->createTexture(w, h, rgba); }
void PlatformWindow::updateTexture(ImTextureID& id, int w, int h, const uint32_t* rgba) {
    b_->updateTexture(id, w, h, rgba);
}
void PlatformWindow::destroyTexture(ImTextureID id) {
    if (b_) b_->destroyTexture(id);
}
void PlatformWindow::rebuildFonts() { b_->rebuildFonts(); }
bool PlatformWindow::usingGL() const { return b_ && b_->usingGL(); }
const char* PlatformWindow::rendererName() const { return b_ ? b_->rendererName() : "none"; }
bool PlatformWindow::headless() const { return headless_; }
void PlatformWindow::readFrame(int& w, int& h, std::vector<uint8_t>& rgb) { b_->readFrame(w, h, rgb); }
int PlatformWindow::width() const { return b_ ? b_->width() : 0; }
int PlatformWindow::height() const { return b_ ? b_->height() : 0; }
std::vector<std::string> PlatformWindow::takeOpenRequests() {
    return b_ ? b_->takeOpenRequests() : std::vector<std::string>{};
}
float PlatformWindow::displayScale() const { return b_ ? b_->displayScale() : 0.f; }

bool PlatformWindow::screenshot(const std::string& path) {
    int w, h;
    std::vector<uint8_t> rgb;
    readFrame(w, h, rgb);
    return platform::writePpm(path, w, h, rgb);
}
