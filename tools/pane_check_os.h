#pragma once
// What pane_check needs from the system: it finds the windows of the program and
// does to them what a user does. pane_check_cocoa.mm, pane_check_x11.cpp and
// pane_check_win32.cpp. The coordinates are those of ImGui (platform_window.h).
#include <cstdint>

inline const char* const kMainTitle = "pane_check main";

using OsWindow = intptr_t;  // 0: none
struct OsRect {
    double x = 0, y = 0, w = 0, h = 0;
};
enum class OsMouse { Move, Down, Up };

bool osStart();  // before the first window; false: no display
void osEnd();
OsWindow osFind(const char* title);  // a window of this program that shows
bool osHasTitleBar(OsWindow w);
OsRect osContents(OsWindow w);
void osMouse(OsWindow w, OsMouse what, double x, double y);
void osMoveBy(OsWindow w, double dx, double dy);
void osResize(OsWindow w, double width, double height);
void osClose(OsWindow w);  // the close button
// The windows that show and that are not one of these two.
int osPopups(OsWindow a, OsWindow b);
