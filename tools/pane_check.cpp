// Self-check of the native windows of the tool panes (issue #190): the mouse, a
// move, a new size, the close button, a list that does not fit and the frame
// read work in the window of a pane.
//
//   pane_check [--software]
//
// The program makes its own mouse events (pane_check_os.h). Exit code 77
// (skipped): there is no display.
#include <cmath>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "app/platform_window.h"
#include "imgui.h"
#include "implot.h"
#include "pane_check_os.h"

extern const unsigned char g_embedded_font[];
extern const size_t g_embedded_font_size;

static int g_fail = 0, g_ok = 0;
static void check(bool ok, const char* what) {
    printf("%s  %s\n", ok ? "ok  " : "FAIL", what);
    ok ? ++g_ok : ++g_fail;
    if (ok || !ImGui::GetCurrentContext()) return;
    const ImGuiIO& io = ImGui::GetIO();
    printf("      pointer %.0f,%.0f in viewport %08X (main %08X), focus %s\n", io.MousePos.x, io.MousePos.y,
           io.MouseHoveredViewport, ImGui::GetMainViewport()->ID, io.AppFocusLost ? "lost" : "kept");
}

static int run(int argc, char** argv) {
    {
        const bool software = argc > 1 && !strcmp(argv[1], "--software");
        ImGui::CreateContext();
        ImPlot::CreateContext();
        ImGuiIO& io = ImGui::GetIO();
        io.IniFilename = nullptr;
        ImFontConfig fc;
        fc.FontDataOwnedByAtlas = false;
        io.Fonts->AddFontFromMemoryTTF((void*)g_embedded_font, (int)g_embedded_font_size, 15.f, &fc);
        PlatformWindow win;
        std::string err;
        if (!win.create(kMainTitle, 700, 500, software, err)) {
            printf("no window: %s\n", err.c_str());
            return 77;
        }
        win.enablePaneWindows();
        check(win.paneWindows(), "the backend has pane windows");
        if (!win.paneWindows()) return 1;
        printf("      renderer: %s\n", win.rendererName());
        check(!software || !win.usingGL(), "the renderer that was asked for");

        bool open = true, combo = false;
        int clicks = 0, mainClicks = 0;
        ImVec2 panePos, paneSize, button, mainButton;
        ImGuiID paneId = 0;
        ImTextureID tex = 0;
        auto frame = [&] {
            win.pumpEvents(0.005);
            win.newFrame();
            ImGui::NewFrame();
            const ImGuiViewport* mv = ImGui::GetMainViewport();
            ImGui::SetNextWindowPos(mv->Pos);
            ImGui::SetNextWindowSize(mv->Size);
            ImGui::Begin("##main", nullptr, ImGuiWindowFlags_NoDecoration | ImGuiWindowFlags_NoBringToFrontOnFocus);
            if (ImGui::Button("main", ImVec2(80, 30))) ++mainClicks;
            mainButton = ImVec2(ImGui::GetItemRectMin().x + 40, ImGui::GetItemRectMin().y + 15);
            ImGui::End();
            if (open) {
                ImGuiWindowClass wc;
                wc.ParentViewportId = 0;
                wc.ViewportFlagsOverrideSet = ImGuiViewportFlags_NoAutoMerge;
                wc.ViewportFlagsOverrideClear = ImGuiViewportFlags_NoDecoration;
                ImGui::SetNextWindowClass(&wc);
                ImGui::SetNextWindowPos(ImVec2(mv->Pos.x + 60, mv->Pos.y + 60), ImGuiCond_FirstUseEver);
                ImGui::SetNextWindowSize(ImVec2(300, 200), ImGuiCond_FirstUseEver);
                if (ImGui::Begin("Pane###pane", &open, ImGuiWindowFlags_NoTitleBar)) {
                    panePos = ImGui::GetWindowPos();
                    paneSize = ImGui::GetWindowSize();
                    paneId = ImGui::GetWindowViewport()->ID;
                    if (ImGui::Button("pane", ImVec2(80, 30))) ++clicks;
                    button = ImVec2(ImGui::GetItemRectMin().x + 40, ImGui::GetItemRectMin().y + 15);
                    if (tex)
                        ImGui::GetWindowDrawList()->AddImage(tex, ImVec2(panePos.x + 100, panePos.y + 100),
                                                             ImVec2(panePos.x + 140, panePos.y + 140));
                    if (combo) ImGui::OpenPopup("list");
                    combo = false;
                    // Larger than the pane: it needs a window of its own.
                    ImGui::SetNextWindowSize(ImVec2(200, 400));
                    if (ImGui::BeginPopup("list")) {
                        ImGui::TextUnformatted("a list");
                        ImGui::EndPopup();
                    }
                }
                ImGui::End();
            }
            ImGui::Render();
            win.render(ImGui::GetDrawData(), ImVec4(0, 0, 0, 1));
        };
        auto frames = [&](int n) { while (n-- > 0) frame(); };
        auto near = [](double a, double b) { return std::fabs(a - b) <= 2.0; };

        frames(12);
        const OsWindow w = osFind("Pane"), m = osFind(kMainTitle);
        check(w && m && w != m, "the pane has a native window with its title");
        if (!w || !m) return 1;
        check(osHasTitleBar(w), "it has a title bar");
        check(paneId != ImGui::GetMainViewport()->ID, "ImGui has a viewport for it");

        const OsRect c = osContents(w);
        check(near(c.x, panePos.x) && near(c.y, panePos.y), "ImGui and the system agree on the position");
        check(near(c.w, paneSize.x) && near(c.h, paneSize.y), "... and on the size");

        auto click = [&](OsWindow at, ImVec2 p) {
            osMouse(at, OsMouse::Move, p.x, p.y);
            frames(4);
            osMouse(at, OsMouse::Down, p.x, p.y);
            frames(4);
            osMouse(at, OsMouse::Up, p.x, p.y);
            frames(4);
        };
        click(w, button);
        check(clicks == 1 && mainClicks == 0, "a click on the button of the pane");
        click(m, mainButton);
        check(clicks == 1 && mainClicks == 1, "a click on the button of the main window");

        // The user moves the window, then changes its size.
        const ImVec2 before = panePos;
        osMoveBy(w, 40, 30);
        frames(8);
        check(near(panePos.x - before.x, 40) && near(panePos.y - before.y, 30), "the pane follows a move of its window");
        osResize(w, 340, 260);
        frames(8);
        check(near(paneSize.x, 340) && near(paneSize.y, 260), "... and a new size");
        click(w, button);
        check(clicks == 2, "a click after the move");
        const ImVec2 still = panePos;
        osMoveBy(m, 26, 0);
        frames(8);
        check(near(still.x, panePos.x) && near(still.y, panePos.y), "a move of the main window does not move the pane");

        // A texture made after the pane was drawn is in the context of the main window.
        const std::vector<uint32_t> green(16 * 16, 0xff00ff00u);
        tex = win.createTexture(16, 16, green.data());
        frames(2);
        int fw = 0, fh = 0;
        std::vector<uint8_t> rgb;
        const bool read = win.readViewport(paneId, fw, fh, rgb);
        check(read && rgb.size() == (size_t)fw * fh * 3, "the frame of the pane can be read");
        if (read) {
            const int x = (int)(120.0 * fw / paneSize.x), y = (int)(120.0 * fh / paneSize.y);
            const uint8_t* p = &rgb[((size_t)y * fw + x) * 3];
            check(p[0] < 8 && p[1] > 247 && p[2] < 8, "... with a texture of the main window at its place");
        }

        check(osPopups(m, w) == 0, "no other window");
        combo = true;
        frames(8);
        check(osPopups(m, w) == 1, "a list larger than the pane has a window without a title bar");
        click(w, button);  // outside the list: closes it
        frames(8);
        check(osPopups(m, w) == 0, "... and it closes");

        osClose(w);
        frames(8);
        check(!open, "the close button closes the pane");
        check(!osFind("Pane"), "... and its window");
        open = true;
        frames(12);
        check(osFind("Pane") != 0, "the pane opens again");
        check(near(panePos.x, still.x) && near(panePos.y, still.y), "... at the same place");
        win.destroyTexture(tex);
    }
    printf("%d ok, %d failed\n", g_ok, g_fail);
    return g_fail ? 1 : 0;
}

int main(int argc, char** argv) {
    if (!osStart()) {
        printf("no display: skipped\n");
        return 77;
    }
    const int r = run(argc, argv);
    osEnd();
    return r;
}
