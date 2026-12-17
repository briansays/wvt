#include "app/platform_gl.h"

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>  // before <GL/gl.h>: WINGDIAPI and APIENTRY
#endif
#ifdef __APPLE__
#define GL_SILENCE_DEPRECATION
#include <OpenGL/gl.h>  // the framework header: the Cocoa and the XQuartz builds
#else
#include <GL/gl.h>
#endif

#include <cstdio>

#include "app/sw_renderer.h"
#include "common/os.h"
#include "imgui_impl_opengl2.h"

static_assert(sizeof(ImDrawIdx) == 4, "large plots need 32-bit indices (see CMakeLists.txt)");

// The OpenGL 1.1 header of Windows does not have it.
#ifndef GL_CLAMP_TO_EDGE
#define GL_CLAMP_TO_EDGE 0x812F
#endif

namespace platform {

void glDrawFrame(int w, int h, ImDrawData* dd, const ImVec4& c) {
    glViewport(0, 0, w, h);
    glClearColor(c.x, c.y, c.z, c.w);
    glClear(GL_COLOR_BUFFER_BIT);
    ImGui_ImplOpenGL2_RenderDrawData(dd);
}

ImTextureID glCreateTexture(int w, int h, const uint32_t* rgba) {
    GLuint tex;
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_2D, tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    return (ImTextureID)(intptr_t)tex;
}

void glUpdateTexture(ImTextureID id, int w, int h, const uint32_t* rgba) {
    glBindTexture(GL_TEXTURE_2D, (GLuint)(intptr_t)id);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
}

void glDestroyTexture(ImTextureID id) {
    GLuint tex = (GLuint)(intptr_t)id;
    glDeleteTextures(1, &tex);
}

void glReadFrame(int w, int h, ImDrawData* lastDraw, const ImVec4& lastClear, std::vector<uint8_t>& rgb) {
    rgb.resize((size_t)w * h * 3);
    std::vector<uint8_t> px((size_t)w * h * 4);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    if (lastDraw) {
        // Draw the frame again, but do not swap: the back buffer is defined.
        glDrawFrame(w, h, lastDraw, lastClear);
        glReadBuffer(GL_BACK);
    } else {
        glReadBuffer(GL_FRONT);
    }
    glReadPixels(0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, px.data());
    for (int y = 0; y < h; ++y)
        for (int x = 0; x < w; ++x)
            for (int c = 0; c < 3; ++c) rgb[((size_t)y * w + x) * 3 + c] = px[((size_t)(h - 1 - y) * w + x) * 4 + c];
}

ImTextureID swCreateTexture(int w, int h, const uint32_t* rgba) {
    auto* t = new SwTexture;
    t->w = w;
    t->h = h;
    t->px.assign(rgba, rgba + (size_t)w * h);
    return (ImTextureID)(intptr_t)t;
}

void swUpdateTexture(ImTextureID id, int w, int h, const uint32_t* rgba) {
    auto* t = (SwTexture*)(intptr_t)id;
    t->w = w;
    t->h = h;
    t->px.assign(rgba, rgba + (size_t)w * h);
}

void swDestroyTexture(ImTextureID id) { delete (SwTexture*)(intptr_t)id; }

void swReadFrame(const SwRenderer& sw, int w, int h, std::vector<uint8_t>& rgb) {
    rgb.resize((size_t)w * h * 3);
    const uint32_t* p = sw.pixels();
    for (size_t i = 0; i < (size_t)w * h; ++i) {
        rgb[i * 3 + 0] = p[i] & 0xff;
        rgb[i * 3 + 1] = (p[i] >> 8) & 0xff;
        rgb[i * 3 + 2] = (p[i] >> 16) & 0xff;
    }
}

bool writePpm(const std::string& path, int w, int h, const std::vector<uint8_t>& rgb) {
    FILE* f = os::openFile(path, "wb");
    if (!f) return false;
    fprintf(f, "P6\n%d %d\n255\n", w, h);
    bool ok = fwrite(rgb.data(), 1, rgb.size(), f) == rgb.size();
    ok = fclose(f) == 0 && ok;
    return ok;
}

}  // namespace platform
