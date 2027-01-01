// Menu bar (issue #19, docs/design/ui-cleanup-plan.md): File / View / Tools / Help on
// the left; on the right the source and what runs in the background
// (transmitting, recording, audio, an export). Also the keyboard help and
// About windows.
#include <algorithm>
#include <cmath>
#include <string>
#include <vector>

#include "app/app.h"
#include "common/build_info.h"
#include "app/file_dialog.h"
#include "gpu/gpu.h"
#include "app/platform_window.h"
#include "common/ui_util.h"

#define STB_IMAGE_IMPLEMENTATION
#define STB_IMAGE_STATIC
#define STBI_ONLY_PNG
#define STBI_NO_STDIO
#if defined(__GNUC__)
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wunused-function"
#pragma GCC diagnostic ignored "-Wsign-compare"
#elif defined(_MSC_VER)
#pragma warning(push)
#pragma warning(disable : 4505)  // unreferenced function with internal linkage (-Wunused-function)
#endif
#include "stb_image.h"
#if defined(__GNUC__)
#pragma GCC diagnostic pop
#elif defined(_MSC_VER)
#pragma warning(pop)
#endif

extern const unsigned char g_embedded_avatar_png[];
extern const size_t g_embedded_avatar_png_size;

namespace {
const ImVec4 kColRec(1.f, 0.32f, 0.32f, 1.f);

struct Key {
    const char* keys;
    const char* what;
};
const Key kFileKeys[] = {
    {"Left / Right", "Pan 10%"},
    {"PgUp / PgDn", "Back / forward one view"},
    {"Home / End", "Jump to the start / end"},
    {"+ / -", "Zoom in / out 2x"},
    {"A", "Show everything (the whole file or segment, full bandwidth)"},
    {"T", "Time markers"},
    {"Z", "Zoom to the time markers"},
    {"F", "Frequency markers"},
    {"M", "Put a point marker (P1, P2) at the pointer on a plot"},
    {"Shift+M", "Clear the point markers"},
    {"Shift+P", "Put a point marker on the strongest spectrum peak in view (again: the next peak)"},
    {"C", "Channel filter on / off"},
    {"B", "Bookmark the view"},
    {"I", "Identify the signals in the view"},
    {"Esc", "Cancel a region selection"},
};
const Key kGlobalKeys[] = {
    {"Ctrl+E", "Export region window (file mode)"},
    {"Ctrl+G", "Signal generator window"},
    {"Ctrl+D", "Audio window"},
    {"Ctrl+Q", "Quit"},
};
const Key kTextKeys[] = {
    {"Ctrl+C / Ctrl+X", "Copy / cut the selected text to the system clipboard"},
    {"Ctrl+V", "Paste from the system clipboard"},
    {"Ctrl+A", "Select all the text in the field"},
};
const Key kMouse[] = {
    {"Wheel", "Zoom the plot under the mouse (over an axis: that axis only)"},
    {"Drag", "Pan"},
    {"Right-drag", "Zoom to a box"},
    {"Double-click", "Fit the plot"},
    {"Ctrl+click", "Tune the channel (spectrum and waterfall)"},
    {"Shift+click", "Play audio from there (waterfall and time plots)"},
    {"Alt+click", "Put a point marker there (as M)"},
    {"Right-click", "Waterfall: export and identification menu. Time plot: its options."},
    {"Overview strip", "Click to jump, drag the box to move, drag its edges to resize"},
    {"Snapshot...", "Status bar: save the plots as PNG files"},
};

void keyTable(const char* id, const Key* keys, size_t n) {
    if (!ImGui::BeginTable(id, 2, ImGuiTableFlags_SizingFixedFit | ImGuiTableFlags_RowBg)) return;
    // The same key column width in every table, so they line up.
    ImGui::TableSetupColumn("key", ImGuiTableColumnFlags_WidthFixed, ImGui::GetFontSize() * 7);
    ImGui::TableSetupColumn("what", ImGuiTableColumnFlags_WidthFixed);
    for (size_t i = 0; i < n; ++i) {
        ImGui::TableNextRow();
        ImGui::TableSetColumnIndex(0);
        ImGui::TextUnformatted(keys[i].keys);
        ImGui::TableSetColumnIndex(1);
        ImGui::TextUnformatted(keys[i].what);
    }
    ImGui::EndTable();
}
}  // namespace

void App::drawMenuBar() {
    if (!ImGui::BeginMenuBar()) return;
    const bool rec = liveRecording();
    if (ImGui::BeginMenu("File")) {
        const bool browse = filedlg::available();
        if (ImGui::MenuItem("Open file...", nullptr, false, !rec)) {
            if (liveMode_) leaveLive();
            browseOpenFile();
        }
        ImGui::SetItemTooltip(browse ? "Choose a recording or a session file in a file browser.\n"
                                       "Or type or paste its path in the File box."
                                     : "Type or paste the path in the File box and press Enter");
        if (ImGui::MenuItem("Export region...", "Ctrl+E", exOpen_, !liveMode_ && file_)) toggleExport();
        if (ImGui::MenuItem("Save plot snapshots...")) openSnapshot();
        if (ImGui::MenuItem("Save file session...", nullptr, false, !liveMode_ && file_)) openSaveSession();
        ImGui::SetItemTooltip("Save the recording, the view, the plot settings and the channel in a file.\n"
                              "To open it again, use Open file... or type its path in the File box.");
        ImGui::Separator();
        if (ImGui::MenuItem("Quit", "Ctrl+Q")) quit_ = true;
        ImGui::EndMenu();
    }
    if (ImGui::BeginMenu("View")) {
        if (!liveMode_) {
            ImGui::MenuItem("Time markers", "T", &tMarkers_);
            ImGui::SetItemTooltip("Two draggable time cursors shown on every plot");
        }
        ImGui::MenuItem("Frequency markers", "F", &fMarkers_);
        if (!liveMode_) {
            ImGui::MenuItem("Symbol cursors", nullptr, &anViewerCursors_, symbolCursorsReady());
            ImGui::SetItemTooltip("The symbol centers of the Symbols tab (Tools > Analysis) on the time plots");
        }
        ImGui::SetItemTooltip("Two draggable frequency cursors on the spectrum and waterfall");
        if (!liveMode_) {
            ImGui::MenuItem("Point markers", nullptr, &pointsShown_);
            ImGui::SetItemTooltip("P1 and P2: press M or Alt+click on a plot to put one at the pointer.\n"
                                  "The status bar shows P2 minus P1 in time, frequency and value.");
            if (ImGui::MenuItem("Point at the next spectrum peak", "Shift+P", false, file_ && wf_)) keyPeakPoint_ = true;
            ImGui::SetItemTooltip("Put P1 (then P2) on the strongest peak of the spectrum in view that has no marker");
            if (ImGui::MenuItem("Clear point markers", "Shift+M", false, pts_[0].set() || pts_[1].set())) clearPoints();
        }
        ImGui::MenuItem("Relative frequency", nullptr, &relFreq_);
        ImGui::SetItemTooltip("Label frequency axes relative to the center frequency");
        ImGui::MenuItem("Peak hold", nullptr, &showPeak_);
        ImGui::SetItemTooltip("Show the peak-hold trace in the spectrum");
        if (liveMode_) {
            ImGui::MenuItem("Density", nullptr, &liveParams_.density);
            ImGui::SetItemTooltip("Show how often each level occurs at each frequency, behind the spectrum");
        }
        if (!liveMode_) {
            ImGui::Separator();
            ImGui::MenuItem("Overview strip", nullptr, &showOverview_);
            ImGui::SetItemTooltip("The whole file's power over time, above the plots.\n"
                                  "Hidden by itself when the window is short.");
            ImGui::MenuItem("I / Q plot", nullptr, &showIQ_);
            ImGui::MenuItem("AM plot", nullptr, &showAM_);
            ImGui::MenuItem("FM plot", nullptr, &showFM_);
            ImGui::MenuItem("PM plot", nullptr, &showPM_);
            ImGui::Separator();
            char annLabel[64];
            snprintf(annLabel, sizeof annLabel, "Annotations (%zu)", annotations_.size());
            ImGui::MenuItem(annLabel, nullptr, &showAnnotations_, !annotations_.empty());
            ImGui::SetItemTooltip("The SigMF annotations of the recording on the waterfall: a box for a band,\n"
                                  "or a band across the plot for an annotation without one.");
            snprintf(annLabel, sizeof annLabel, "Identification (%zu)###identshow", idRes_ ? idRes_->sig.size() : 0);
            ImGui::MenuItem(annLabel, nullptr, &showIdentify_, idRes_ != nullptr);
            ImGui::SetItemTooltip("The boxes and the labels of the Identify button on the waterfall");
        }
        ImGui::Separator();
        if (ImGui::MenuItem("Show everything", "A")) showAll();
        ImGui::EndMenu();
    }
    if (ImGui::BeginMenu("Tools")) {
        ImGui::MenuItem("Signal generator", "Ctrl+G", &sgOpen_);
        ImGui::MenuItem("Audio", "Ctrl+D", &auOpen_);
        ImGui::MenuItem("Analysis", "Ctrl+Y", &anOpen_, !liveMode_);
        ImGui::MenuItem("Suppression", "Ctrl+U", &supOpen_, !liveMode_);
        ImGui::SetItemTooltip("Find the signals that match RF parameters, highlight them,\n"
                              "and suppress them in an exported copy of the recording.");
        if (gpuInfo().available) {
            ImGui::Separator();
            bool on = gpuEnabled();
            if (ImGui::MenuItem("Use the GPU", nullptr, &on)) {
                gpuSetEnabled(on);
                wfWorker_->invalidate();  // compute the view again on the new side
            }
            ImGui::SetItemTooltip("Compute the waterfall, the live spectrum and the channel filter on the %s.\n"
                                  "Off: use the CPU (to compare, or after a driver problem).",
                                  gpuInfo().model.c_str());
        }
        ImGui::EndMenu();
    }
    if (ImGui::BeginMenu("Help")) {
        if (ImGui::MenuItem("Keyboard and mouse")) helpOpen_ = true;
        if (ImGui::MenuItem("About wvt")) aboutOpen_ = true;
        ImGui::EndMenu();
    }

    // --- right side: background activity, then the source ---
    const ImGuiStyle& st = ImGui::GetStyle();
    const bool txOn = tx_ && tx_->running();
    const bool auOn = audio_ && audio_->running();
    const Recorder::Status rs = rec ? live_->recorder().status() : Recorder::Status{};
    std::string recText, exText;
    if (rec) recText = "REC " + fmtSI(rs.seconds, "s", 3);
    if (exportBusy()) {
        char b[32];
        snprintf(b, sizeof b, "Export %.0f%%", exSt_.progress * 100);
        exText = b;
    }
    auto btnW = [&](const char* t) { return ImGui::CalcTextSize(t).x + st.FramePadding.x * 2 + st.ItemSpacing.x; };
    const float srcW = ImGui::CalcTextSize("Device").x + ImGui::GetFrameHeight() + st.FramePadding.x * 2;
    float w = ImGui::CalcTextSize("Source").x + st.ItemInnerSpacing.x + srcW;
    if (txOn) w += btnW("TX ON");
    if (rec) w += ImGui::CalcTextSize(recText.c_str()).x + st.ItemSpacing.x;
    if (auOn) w += btnW("Audio");
    if (!exText.empty()) w += btnW(exText.c_str());
    ImGui::SameLine(std::max(ImGui::GetCursorPosX(), ImGui::GetWindowContentRegionMax().x - w));
    if (txOn) {
        if (redButton("TX ON")) sgOpen_ = true;
        tooltipAlways("The signal generator is transmitting. Click to open it.");
    }
    if (rec) {
        ImGui::TextColored(kColRec, "%s", recText.c_str());
        ImGui::SetItemTooltip("Recording to %s", rs.dataPath.c_str());
    }
    if (auOn) {
        if (ImGui::Button("Audio")) auOpen_ = true;
        tooltipAlways("Audio is playing. Click to open the audio window.");
    }
    if (!exText.empty()) {
        if (ImGui::Button(exText.c_str())) exOpen_ = true;
        tooltipAlways("An export is running. Click to open the export window.");
    }
    drawSourceSelector(srcW);
    ImGui::EndMenuBar();
}

void App::drawHelpWindows() {
    const float fs = ImGui::GetFontSize();
    if (helpOpen_) {
        ImGui::SetNextWindowSize(ImVec2(fs * 34, 0), ImGuiCond_Appearing);
        if (beginPane("Keyboard and mouse###help", &helpOpen_, ImGuiWindowFlags_AlwaysAutoResize)) {
            ImGui::SeparatorText("File mode");
            keyTable("##kfile", kFileKeys, std::size(kFileKeys));
            ImGui::SeparatorText("Everywhere");
            keyTable("##kglobal", kGlobalKeys, std::size(kGlobalKeys));
            ImGui::SeparatorText("In a text field");
            keyTable("##ktext", kTextKeys, std::size(kTextKeys));
#ifdef __APPLE__
            ImGui::TextDisabled("The Command key also works as Ctrl.");
#endif
            ImGui::SeparatorText("Mouse");
            keyTable("##kmouse", kMouse, std::size(kMouse));
            ImGui::TextDisabled("Keys don't act while a text box has the focus.");
        }
        ImGui::End();
    }
    if (aboutOpen_) {
        if (beginPane("About wvt###about", &aboutOpen_, ImGuiWindowFlags_AlwaysAutoResize)) {
            if (!avatarTried_) {  // decode once; without it the window just has no picture
                avatarTried_ = true;
                int w = 0, h = 0, n = 0;
                if (unsigned char* px = stbi_load_from_memory(g_embedded_avatar_png, (int)g_embedded_avatar_png_size,
                                                              &w, &h, &n, 4)) {
                    avatarTex_ = win_.createTexture(w, h, (const uint32_t*)px);
                    stbi_image_free(px);
                }
            }
            if (avatarTex_) {
                const float side = std::round(ImGui::GetTextLineHeightWithSpacing() * 4.f);
                const ImVec2 p = ImGui::GetCursorScreenPos();  // rounded corners
                ImGui::Dummy(ImVec2(side, side));
                ImGui::GetWindowDrawList()->AddImageRounded(avatarTex_, p, ImVec2(p.x + side, p.y + side), ImVec2(0, 0),
                                                            ImVec2(1, 1), IM_COL32_WHITE, side * 0.2f);
                ImGui::SameLine(0, ImGui::GetStyle().ItemSpacing.x * 2);
                ImGui::BeginGroup();
                ImGui::Dummy(ImVec2(0, side * 0.5f - ImGui::GetTextLineHeightWithSpacing()));
                ImGui::TextUnformatted("wvt - IQ waveform viewer");
                ImGui::TextDisabled("github.com/briansays");
                ImGui::EndGroup();
            } else {
                ImGui::TextUnformatted("wvt - IQ waveform viewer");
            }
            ImGui::Separator();
            ImGui::Text("Version: %s", buildVersionTag());  // blank on a commit with no version tag
            ImGui::Text("Build: %s", buildGitHash());
            const GpuInfo& g = gpuInfo();
            ImGui::Text("Renderer: %s", win_.rendererName());
            if (!g.built) ImGui::TextUnformatted("GPU: not built in (CPU only)");
            else if (!g.available) ImGui::Text("GPU (%s): not used, %s", g.backend.c_str(), g.reason.c_str());
            else ImGui::Text("GPU (%s): %s, %s", g.backend.c_str(), g.name.c_str(), g.version.c_str());
            ImGui::Text("Dear ImGui %s, ImPlot %s", IMGUI_VERSION, IMPLOT_VERSION);
        }
        ImGui::End();
    }
}
