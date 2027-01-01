// The identification on the File view ("Identify the signals in the view" in
// docs/MANUAL.md): a best guess of what each signal in the view is, as labels
// on the waterfall. The work is identifyScan (dsp/identify_scan.h), on its own
// worker. The result stays at its time and frequency while the view moves,
// until the next identification, Clear, or another file or format.
#include <algorithm>
#include <cmath>

#include "app/app.h"
#include "common/log.h"

namespace {
constexpr int kMaxBoxesDrawn = 3000;

ImU32 levelColor(const IdentScanSignal& s, int alpha) {
    if (s.ident.forms.empty()) return IM_COL32(200, 200, 200, alpha);
    switch (s.ident.forms[0].level) {
        case IdentLevel::High: return IM_COL32(110, 240, 140, alpha);
        case IdentLevel::Medium: return IM_COL32(255, 225, 90, alpha);
        default: return IM_COL32(255, 170, 110, alpha);
    }
}
}  // namespace

bool App::identifyBusy() const { return idWorker_ && idWorker_->busy(); }

void App::clearIdentify() {
    idRes_.reset();
    idHit_ = idMenu_ = -1;
    idWant_ = false;
    if (idWorker_) idWorker_->cancel();
}

void App::identifyView() {
    if (!file_ || liveMode_) return;
    IdentScanReq q;
    q.src = Source{file_, fp_, fs_, fc_};
    q.lo = segS0_;
    q.hi = segS1_;
    q.s0 = std::clamp<int64_t>((int64_t)std::floor(tmin_ * fs_), segS0_, segS1_);
    q.s1 = std::clamp<int64_t>((int64_t)std::ceil(tmax_ * fs_), segS0_, segS1_);
    q.bandLo = fmin_;
    q.bandHi = fmax_;
    q.detect = anReq_.detect;
    idWorker_->invalidate();  // also when the view is the same as before
    idWorker_->submit(q);
    idWant_ = true;
}

void App::pollIdentify() {
    while (auto r = idWorker_->take()) {
        const Source& s = r->req.src;
        if (!idWant_ || s.file != file_ || !(s.fp == fp_) || s.fs != fs_ || s.fc != fc_) continue;  // cancelled, or for the file before
        idHit_ = idMenu_ = -1;
        if (!r->err.empty()) {
            status_ = "Identify: " + r->err;
            idRes_.reset();
            continue;
        }
        idRes_ = r;
        showIdentify_ = true;
        const size_t n = r->sig.size();
        status_ = n ? "Identify: " + std::to_string(n) + (n == 1 ? " signal, " : " signals, ") + std::to_string(r->identified()) + " with a guess"
                    : "Identify: no signal in the view is over the threshold (refer to the Detection tab of the Analysis window)";
        if (r->skipped) status_ += ", " + std::to_string(r->skipped) + " left out (too weak, too short, or a side lobe)";
        if (r->more) status_ += " (the strongest only: zoom in for the others)";
        LOG_INFO("identify", "%zu signals, %d with a guess, %d skipped, %.0f ms", n, r->identified(), r->skipped, r->seconds * 1e3);
        for (const IdentScanSignal& u : r->sig) {
            const Detection& b = u.strongest();
            LOG_DEBUG("identify", "%s, %s wide, %zu times on: %s", fmtSI(b.fCenter, "Hz", 9).c_str(), fmtSI(b.bw(), "Hz", 4).c_str(),
                      u.on.size(), identLabel(u).c_str());
        }
    }
}

// The button over the spectrum. One width in both states, so that a click does not move the controls.
void App::drawIdentifyControls() {
    const float w = ImGui::CalcTextSize("Identify").x + ImGui::GetStyle().FramePadding.x * 2;
    flow(w);
    if (identifyBusy() && idWant_) {
        if (ImGui::Button("Cancel###ident", ImVec2(w, 0))) {
            idWant_ = false;
            idWorker_->cancel();
            status_ = "Identify: cancelled";
            return;
        }
        ImGui::SetItemTooltip("Stop the identification");
        const float f = idWorker_->progress();
        status_ = "Identify: working..." + (f >= 0 ? " " + std::to_string(std::min(99, (int)(100 * f))) + " %" : std::string());
        return;
    }
    if (ImGui::Button("Identify###ident", ImVec2(w, 0))) identifyView();
    ImGui::SetItemTooltip("Find the signals in the view, and label each one on the waterfall with a best guess of what it is (I).\n"
                          "Hold the mouse over a label for the reasons. Right-click the waterfall to analyze a signal,\n"
                          "or to remove the labels. The threshold is on the Detection tab of the Analysis window.");
}

// The boxes and labels, inside the waterfall plot (x: frequency, y: time).
void App::drawIdentify() {
    idHit_ = -1;
    if (!idRes_ || !showIdentify_ || liveMode_) return;
    const ImPlotRect lim = ImPlot::GetPlotLimits();
    const double tLo = std::min(lim.Y.Min, lim.Y.Max), tHi = std::max(lim.Y.Min, lim.Y.Max);
    ImDrawList* dl = ImPlot::GetPlotDrawList();
    const ImVec2 mouse = ImGui::GetIO().MousePos, pp = ImPlot::GetPlotPos(), ps = ImPlot::GetPlotSize();
    const bool hovered = ImPlot::IsPlotHovered();
    const float fh = ImGui::GetFontSize();
    int hit = -1, drawn = 0;
    float hitArea = INFINITY;
    auto under = [&](const ImVec2& a, const ImVec2& b, int i) {
        if (!hovered || mouse.x < a.x - 2 || mouse.x > b.x + 2 || mouse.y < a.y - 2 || mouse.y > b.y + 2) return;
        const float area = (b.x - a.x + 4) * (b.y - a.y + 4);
        if (area < hitArea) {
            hitArea = area;
            hit = i;
        }
    };
    struct Label {
        ImVec2 a, b;
        int sig;
        std::string text;
    };
    std::vector<Label> labels;
    ImPlot::PushPlotClipRect();
    for (size_t i = 0; i < idRes_->sig.size(); ++i) {
        const IdentScanSignal& s = idRes_->sig[i];
        const std::string text = identLabel(s);
        const ImVec2 ts = ImGui::CalcTextSize(text.c_str());
        bool labelled = false;
        for (const Detection& u : s.on) {
            if (u.t1 < tLo || u.t0 > tHi || u.fHi < lim.X.Min || u.fLo > lim.X.Max) continue;
            if (++drawn > kMaxBoxesDrawn) break;
            const ImVec2 p = ImPlot::PlotToPixels(u.fLo, u.t0), q = ImPlot::PlotToPixels(u.fHi, u.t1);
            const ImVec2 a(std::min(p.x, q.x), std::min(p.y, q.y));
            const ImVec2 b(std::max(std::max(p.x, q.x), a.x + 2), std::max(std::max(p.y, q.y), a.y + 2));
            dl->AddRect(a, b, levelColor(s, 220), 0, 0, 1.5f);
            under(a, b, (int)i);
            if (labelled) continue;
            // One label for a signal: inside its box when it fits, else beside
            // it, where no other label is. The strongest signal is the first.
            const float w = ts.x + 6, h = fh + 2;
            const float y = std::clamp(a.y, pp.y, std::max(pp.y, pp.y + ps.y - h));
            const float left = std::max(a.x, pp.x);
            std::vector<ImVec2> at;
            if (std::min(b.x, pp.x + ps.x) - left >= w) at.emplace_back(left, y);
            const float low = std::max(y + h, std::min(b.y, pp.y + ps.y) - h);  // down along a tall box
            const int rows = std::clamp((int)((low - y) / h) + 1, 1, 30);
            for (int k = 0; k < rows; ++k) {
                at.emplace_back(b.x + 2, y + (float)k * h);
                at.emplace_back(a.x - 2 - w, y + (float)k * h);
            }
            for (const ImVec2& o : at) {
                const ImVec2 e(o.x + w, o.y + h);
                if (o.x < pp.x || e.x > pp.x + ps.x || o.y < pp.y || e.y > pp.y + ps.y) continue;
                if (std::any_of(labels.begin(), labels.end(),
                                [&](const Label& l) { return o.x < l.b.x && e.x > l.a.x && o.y < l.b.y && e.y > l.a.y; }))
                    continue;
                labels.push_back({o, e, (int)i, text});
                labelled = true;
                break;
            }
        }
    }
    for (const Label& l : labels) {
        dl->AddRectFilled(l.a, l.b, IM_COL32(0, 0, 0, 185), 2);
        dl->AddText(ImVec2(l.a.x + 3, l.a.y + 1), levelColor(idRes_->sig[(size_t)l.sig], 255), l.text.c_str());
        if (hovered && mouse.x >= l.a.x && mouse.x <= l.b.x && mouse.y >= l.a.y && mouse.y <= l.b.y) hit = l.sig;
    }
    // The boxes of the one under the mouse, wider: they show which box a label is for.
    if (hit >= 0) {
        int n = 0;
        for (const Detection& u : idRes_->sig[(size_t)hit].on) {
            if (u.t1 < tLo || u.t0 > tHi || ++n > kMaxBoxesDrawn) continue;
            const ImVec2 p = ImPlot::PlotToPixels(u.fLo, u.t0), q = ImPlot::PlotToPixels(u.fHi, u.t1);
            dl->AddRect(ImVec2(std::min(p.x, q.x) - 1, std::min(p.y, q.y) - 1), ImVec2(std::max(p.x, q.x) + 1, std::max(p.y, q.y) + 1),
                        IM_COL32(255, 255, 255, 255), 0, 0, 2.5f);
        }
    }
    ImPlot::PopPlotClipRect();
    if (hit < 0) return;
    idHit_ = hit;
    drawIdentifyTooltip(idRes_->sig[(size_t)hit]);
}

void App::drawIdentifyTooltip(const IdentScanSignal& s) {
    if (!ImGui::BeginTooltip()) return;
    ImGui::PushTextWrapPos(ImGui::GetFontSize() * 32);
    const Detection& u = s.strongest();
    ImGui::Text("%s, %s wide, SNR %.0f dB", fmtSI(u.fCenter, "Hz", 9).c_str(), fmtSI(u.bw(), "Hz", 4).c_str(), u.snrDb);
    if (s.on.size() > 1) ImGui::Text("On %zu times in %s", s.on.size(), fmtSI(s.t1() - s.t0(), "s", 4).c_str());
    const IdentRes& r = s.ident;
    if (r.forms.empty()) {
        ImGui::TextUnformatted("Unknown: no form fits the signal.");
    } else {
        ImGui::SeparatorText("Form of the signal");
        for (size_t i = 0; i < std::min<size_t>(r.forms.size(), 3); ++i)
            ImGui::Text("%s (%s)", r.forms[i].text.c_str(), identLevelName(r.forms[i].level));
        for (const std::string& w : r.forms[0].why) {
            ImGui::Bullet();
            ImGui::TextWrapped("%s", w.c_str());
        }
        if (!r.matches.empty()) {
            ImGui::SeparatorText("Known signals that fit");
            for (size_t i = 0; i < std::min<size_t>(r.matches.size(), 3); ++i)
                ImGui::Text("%s, %s (%s)", r.matches[i].name.c_str(), r.matches[i].where.c_str(), identLevelName(r.matches[i].level));
        }
    }
    for (const std::string& n : r.notes) ImGui::TextWrapped("%s", n.c_str());
    ImGui::TextDisabled("Right-click to analyze it. The confidence is not a probability.");
    ImGui::PopTextWrapPos();
    ImGui::EndTooltip();
}

// The items of the waterfall's right-click menu.
void App::drawIdentifyMenu() {
    // The menu is for the signal that was under the mouse when it opened.
    const bool on = idRes_ && idMenu_ >= 0 && idMenu_ < (int)idRes_->sig.size() && !liveMode_;
    if (on && ImGui::MenuItem("Analyze this signal")) {
        // As the Detection tab does: its time goes to the time markers, and its band to the channel.
        const AnaRegion g = idRes_->sig[(size_t)idMenu_].reg;
        setChannel(g.chanOffset, g.chanBw);
        tMarkers_ = true;
        tm1_ = (double)g.s0 / fs_;
        tm2_ = (double)g.s1 / fs_;
        anRegion_ = 1;
        anUseChan_ = true;
        openAnalysis((int)AnaKind::Identify);
        status_ = "Identify: the time markers and the channel are on the signal";
    }
    if (ImGui::MenuItem("Identify the signals in the view", "I", false, file_ && !liveMode_ && !(identifyBusy() && idWant_))) identifyView();
    if (ImGui::MenuItem("Clear the identification", nullptr, false, idRes_ != nullptr)) {
        clearIdentify();
        status_ = "Identify: labels removed";
    }
}
