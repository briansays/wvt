#pragma once
// Code that the X11 window and the Win32 window share (platform_window.h):
// the OpenGL textures and frame read, the software renderer textures and
// frame read, and the PPM screenshot. The caller makes its own OpenGL
// context current first.
#include <cstdint>
#include <string>
#include <vector>

#include "imgui.h"

class SwRenderer;

namespace platform {

// OpenGL 1.1 (with the imgui_impl_opengl2 backend)
void glDrawFrame(int w, int h, ImDrawData* dd, const ImVec4& clear);
ImTextureID glCreateTexture(int w, int h, const uint32_t* rgba);
void glUpdateTexture(ImTextureID id, int w, int h, const uint32_t* rgba);
void glDestroyTexture(ImTextureID id);
// The frame as RGB, top row first. With lastDraw, the frame is drawn again
// into the back buffer and read from there: the front buffer cannot be read
// back on all systems (Mesa on Xvfb gives black).
void glReadFrame(int w, int h, ImDrawData* lastDraw, const ImVec4& lastClear, std::vector<uint8_t>& rgb);

// The software renderer (sw_renderer.h)
ImTextureID swCreateTexture(int w, int h, const uint32_t* rgba);
void swUpdateTexture(ImTextureID id, int w, int h, const uint32_t* rgba);
void swDestroyTexture(ImTextureID id);
void swReadFrame(const SwRenderer& sw, int w, int h, std::vector<uint8_t>& rgb);

// A binary PPM (P6) file.
bool writePpm(const std::string& path, int w, int h, const std::vector<uint8_t>& rgb);

}  // namespace platform
