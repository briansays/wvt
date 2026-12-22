// The Suppression window (issue #161, "Signal suppression" in docs/MANUAL.md,
// docs/design/suppression-plan.md): signal detection on a scope of the file
// (the view, the channel's band in the view, the time markers or the whole
// segment), rules on the parameters of the signals, and the matches
// highlighted on the waterfall and suppressed in an exported copy. The
// before / after pictures are the scan's spectrogram: the "after" one is an
// instant estimate (the mask on the picture) and then the true result (the
// suppressed samples, on their own worker). File mode only.

#include <algorithm>
#include <cfloat>
#include <cmath>

#include "app/app.h"
#include "common/log.h"
#include "dsp/detect.h"

namespace {
const ImU32 kMatchEdge = IM_COL32(255, 80, 200, 230), kMatchFill = IM_COL32(255, 80, 200, 30);
const ImU32 kMatchFaint = IM_COL32(255, 80, 200, 90);
const ImU32 kOtherEdge = IM_COL32(255, 255, 255, 110), kSelEdge = IM_COL32(255, 90, 90, 255);
const char* kScopeNames[] = {"View", "Channel in the view", "Time markers", "Whole segment"};
const char* const kScopeKeys[] = {"view", "channel", "markers", "segment"};  // the session's names
const char* kLayoutNames[] = {"Before and after", "Before", "After"};
const int kNffts[] = {256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536};
constexpr size_t kMaxBoxesDrawn = 5000;

float emW(float chars) { return ImGui::GetFontSize() * chars * 0.55f + ImGui::GetStyle().FramePadding.x * 2; }

void labelled(const char* text) {
    ImGui::AlignTextToFramePadding();
    ImGui::TextUnformatted(text);
    ImGui::SameLine(0, ImGui::GetStyle().ItemInnerSpacing.x);
}

// With withAuto, 0 is an entry: "Auto".
bool nfftCombo(const char* id, int& n, bool withAuto = false) {
    char cur[32];
    if (withAuto && n == 0)
        snprintf(cur, sizeof cur, "Auto");
    else
        snprintf(cur, sizeof cur, "%d", n);
    ImGui::SetNextItemWidth(emW(9));
    bool ch = false;
    if (ImGui::BeginCombo(id, cur)) {
        if (withAuto && ImGui::Selectable("Auto", n == 0)) {
            n = 0;
            ch = true;
        }
        for (int v : kNffts) {
            char b[32];
            snprintf(b, sizeof b, "%d", v);
            if (ImGui::Selectable(b, v == n)) {
                n = v;
                ch = true;
            }
        }
        ImGui::EndCombo();
    }
    return ch;
}

// A value where 0 means "not set" (an empty box with the hint).
void optionalSI(const char* id, double& v, const char* unit, float chars, const char* hint) {
    double x = v > 0 ? v : -1;
    if (InputSIOptional(id, &x, unit, emW(chars), hint)) v = x > 0 ? x : 0;
}

std::string dbText(double v, const char* unit) {
    if (!std::isfinite(v)) return "-";
    char b[48];
    snprintf(b, sizeof b, "%.1f %s", v, unit);
    return b;
}
}  // namespace

bool App::suppressionBusy() const {
    return (supScanWorker_ && supScanWorker_->busy()) || (supRenderWorker_ && supRenderWorker_->busy());
}

void App::clearSuppression() {
    supScan_.reset();
    supRender_.reset();
    supMatch_.clear();
    supIsMatch_.clear();
    supBoxes_.clear();
    supAfter_.clear();
    supFor_ = nullptr;
    supFitFor_ = nullptr;
    supSel_ = -1;
    supHold_ = false;
    if (supScanWorker_) supScanWorker_->invalidate();
    if (supRenderWorker_) supRenderWorker_->invalidate();
}

void App::pollSuppression() {
    auto sameSource = [&](const Source& s) { return s.file == file_ && s.fp == fp_ && s.fs == fs_ && s.fc == fc_; };
    if (supScanWorker_)
        while (auto r = supScanWorker_->take()) {
            if (!sameSource(r->req.src)) continue;  // for the file before
            supScan_ = r;
            supSel_ = -1;
            supFor_ = nullptr;  // match again
            anTex_[7].key = anTex_[8].key = nullptr;
            if (!r->err.empty()) LOG_DEBUG("suppress", "scan: %s", r->err.c_str());
            else
                LOG_DEBUG("suppress", "scan: %zu signals in %.0f ms", r->detect.sig.size(), r->seconds * 1e3);
        }
    if (supRenderWorker_)
        while (auto r = supRenderWorker_->take()) {
            if (!sameSource(r->req.scan.src)) continue;
            supRender_ = r;
            anTex_[8].key = nullptr;
        }
}

bool App::suppressScanReq(SuppressScanReq& q, std::string& why) const {
    q = SuppressScanReq();
    if (!file_) {
        why = "Open a file first.";
        return false;
    }
    q.src = Source{file_, fp_, fs_, fc_};
    q.detect = supDetect_;
    double t0 = tmin_, t1 = tmax_;
    if (supScope_ == 1) {
        if (!demod_.chanEnable) {
            why = "The channel filter is off. Turn it on (C), or choose another scope.";
            return false;
        }
        q.bandLo = fc_ + demod_.chanOffset - demod_.chanBw / 2;
        q.bandHi = fc_ + demod_.chanOffset + demod_.chanBw / 2;
    } else if (supScope_ == 2) {
        if (!tMarkers_) {
            why = "Turn on the time markers (View > Time markers, or T), and put them around the signals.";
            return false;
        }
        t0 = std::min(tm1_, tm2_);
        t1 = std::max(tm1_, tm2_);
    } else if (supScope_ == 3) {
        t0 = tBegin();
        t1 = tEnd();
    }
    q.s0 = std::clamp<int64_t>((int64_t)std::floor(t0 * fs_), segS0_, segS1_);
    q.s1 = std::clamp<int64_t>((int64_t)std::ceil(t1 * fs_), segS0_, segS1_);
    if (q.s1 - q.s0 < 64) {
        why = "The scope is too short. Select a longer region.";
        return false;
    }
    return true;
}

void App::updateSuppressMatches() {
    const SuppressScanRes* s = supScan_.get();
    if (s == supFor_ && supRules_ == supForRules_ && supParams_ == supForParams_ && supSuppress_ == supForSuppress_) return;
    supFor_ = s;
    supForRules_ = supRules_;
    supForParams_ = supParams_;
    supForSuppress_ = supSuppress_;
    supMatch_.clear();
    supIsMatch_.clear();
    supBoxes_.clear();
    supAfter_.clear();
    anTex_[8].key = nullptr;
    if (!s) return;
    const std::vector<Detection>& sig = s->detect.sig;
    supIsMatch_.assign(sig.size(), 0);
    for (size_t i = 0; i < sig.size(); ++i)
        if (suppressMatch(sig[i], supRules_, i < s->shapes.size() && s->shapes[i] ? s->shapes[i]->sk : NAN)) {
            supIsMatch_[i] = 1;
            supMatch_.push_back((int)i);
            supBoxes_.push_back({sig[i].t0, sig[i].t1, sig[i].fLo, sig[i].fHi, i < s->shapes.size() ? s->shapes[i] : nullptr});
        }
    if (supSuppress_) suppressPreview(s->detect, suppressMask(supBoxes_, supParams_, fs_), supParams_, supAfter_);
    else supAfter_ = s->detect.img;
}

// The matched signals on the waterfall (x: frequency, y: time).
void App::drawSuppressHighlights() {
    if (!supOpen_ || !supHighlight_ || liveMode_ || !supScan_ || supMatch_.empty()) return;
    const std::vector<Detection>& sig = supScan_->detect.sig;
    const ImPlotRect lim = ImPlot::GetPlotLimits();
    const double tLo = std::min(lim.Y.Min, lim.Y.Max), tHi = std::max(lim.Y.Min, lim.Y.Max);
    ImDrawList* dl = ImPlot::GetPlotDrawList();
    const float fh = ImGui::GetFontSize();
    const char* label = supSuppress_ ? "suppress" : "match";
    ImPlot::PushPlotClipRect();
    size_t drawn = 0;
    for (int i : supMatch_) {
        const Detection& u = sig[(size_t)i];
        if (u.t1 < tLo || u.t0 > tHi) continue;
        if (++drawn > kMaxBoxesDrawn) break;
        const ImVec2 p = ImPlot::PlotToPixels(u.fLo, u.t0), q = ImPlot::PlotToPixels(u.fHi, u.t1);
        const ImVec2 lo(std::min(p.x, q.x), std::min(p.y, q.y));
        const ImVec2 hi(std::max(std::max(p.x, q.x), lo.x + 2), std::max(std::max(p.y, q.y), lo.y + 2));
        dl->AddRectFilled(lo, hi, kMatchFill);
        dl->AddRect(lo, hi, i == supSel_ ? kSelEdge : kMatchEdge, 0, 0, i == supSel_ ? 2.5f : 1.5f);
        if (hi.y - lo.y > fh + 2 && hi.x - lo.x > 4 * fh)
            dl->AddText(ImVec2(lo.x + 3, lo.y + 1), kMatchEdge, label);
    }
    ImPlot::PopPlotClipRect();
}

void App::drawSuppressPicture(const char* id, bool after, float w, float h) {
    const SuppressScanRes& s = *supScan_;
    const DetectRes& d = s.detect;
    // No ImPlot menu: a right-click on a box sets the rules from its signal.
    if (!ImPlot::BeginPlot(id, ImVec2(w, h), ImPlotFlags_NoLegend | ImPlotFlags_NoMenus)) return;
    ImPlot::SetupAxes("Time", "Frequency");
    ImPlot::SetupAxisFormat(ImAxis_X1, formatAxisSI, &supTFmt_);
    ImPlot::SetupAxisFormat(ImAxis_Y1, formatValueSI, (void*)"Hz");
    ImPlot::SetupAxisLinks(ImAxis_X1, &supLinkT0_, &supLinkT1_);
    ImPlot::SetupAxisLinks(ImAxis_Y1, &supLinkF0_, &supLinkF1_);
    setupSpacedTicks(ImAxis_X1, supTFmt_, 0);  // spaced by the width of the last frame
    if (d.imgW > 0) {
        // The true result when it is for these settings, else the instant estimate.
        SuppressRenderReq want;
        want.scan = s.req;
        want.geom = s.geom;
        want.boxes = supBoxes_;
        want.params = supParams_;
        const bool rendered = after && supSuppress_ && supRender_ && supRender_->err.empty() && supRender_->req == want &&
                              supRender_->imgW == d.imgW && supRender_->imgH == d.imgH;
        const std::vector<float>& img = !after ? d.img : rendered ? supRender_->img : supAfter_;
        const int slot = after ? 8 : 7;
        if (img.size() == d.img.size()) {
            analysisTexture(slot, rendered ? (const void*)supRender_.get() : (const void*)&img, img, d.imgW, d.imgH, false,
                            d.dispLo, d.dispHi);
            ImPlot::PlotImage("##simg", anTex_[slot].id, ImPlotPoint(d.tLo, d.fLo), ImPlotPoint(d.tHi, d.fHi));
        }
        if (after && supSuppress_ && !supBoxes_.empty()) {
            const char* note = rendered ? "rendered" : supRenderOn_ ? "estimate, rendering..." : "estimate";
            ImPlot::Annotation(supLinkT0_, supLinkF1_, ImVec4(0, 0, 0, 0.6f), ImVec2(4, 4), false, "%s", note);
        }
    }
    if (s.req.bandHi > s.req.bandLo) {
        const double band[2] = {d.searchLo, d.searchHi};
        ImPlot::SetNextLineStyle(ImVec4(1, 1, 1, 0.35f));
        ImPlot::PlotInfLines("Searched band", band, 2, ImPlotInfLinesFlags_Horizontal);
    }
    ImDrawList* dl = ImPlot::GetPlotDrawList();
    ImPlot::PushPlotClipRect();
    const size_t nb = std::min(d.sig.size(), kMaxBoxesDrawn);
    for (size_t i = 0; i < nb; ++i) {
        const bool m = i < supIsMatch_.size() && supIsMatch_[i];
        if (!m && !supShowOthers_ && (int)i != supSel_) continue;
        const Detection& u = d.sig[i];
        const ImVec2 a = ImPlot::PlotToPixels(u.t0, u.fHi), b = ImPlot::PlotToPixels(u.t1, u.fLo);
        const ImVec2 lo(std::min(a.x, b.x - 2), a.y), hi(std::max(b.x, a.x + 2), std::max(b.y, a.y + 2));
        const bool sel = (int)i == supSel_;
        // On the after picture the matches are faint, so that what is left in them shows.
        const ImU32 edge = sel ? kSelEdge : m ? (after ? kMatchFaint : kMatchEdge) : kOtherEdge;
        // A match is wider than the others on both pictures: not told by its color only.
        dl->AddRect(lo, hi, edge, 0, 0, sel ? 2.5f : m ? 1.5f : 1.f);
    }
    ImPlot::PopPlotClipRect();
    // A click on a box selects its signal (the smallest under the mouse); a
    // right-click also opens "Rules from a signal".
    const bool rightClick = ImPlot::IsPlotHovered() && ImGui::IsMouseReleased(ImGuiMouseButton_Right) &&
                            ImGui::GetMouseDragDelta(ImGuiMouseButton_Right).x == 0 &&
                            ImGui::GetMouseDragDelta(ImGuiMouseButton_Right).y == 0;
    if (rightClick || (ImPlot::IsPlotHovered() && ImGui::IsMouseReleased(ImGuiMouseButton_Left) &&
                       ImGui::GetMouseDragDelta(ImGuiMouseButton_Left).x == 0 &&
                       ImGui::GetMouseDragDelta(ImGuiMouseButton_Left).y == 0)) {
        const ImPlotPoint m = ImPlot::GetPlotMousePos();
        int best = -1;
        double area = INFINITY;
        for (size_t i = 0; i < nb; ++i) {
            const Detection& u = d.sig[i];
            if (m.x >= u.t0 && m.x <= u.t1 && m.y >= u.fLo && m.y <= u.fHi && u.duration() * u.bw() < area) {
                area = u.duration() * u.bw();
                best = (int)i;
            }
        }
        if (best >= 0) {
            supSel_ = best;
            if (rightClick) {
                supFillFor_ = best;
                supFillOpen_ = true;
            }
        }
    }
    ImPlot::EndPlot();
}

void App::drawSuppressWindow() {
    pollSuppression();
    if (!supOpen_ || liveMode_) return;
    const float fs = ImGui::GetFontSize();
    const ImGuiViewport* vp = ImGui::GetMainViewport();
    // At most the screen less the window's offset, so that nothing opens off the screen.
    ImGui::SetNextWindowSize(ImVec2(std::min(fs * 64, vp->WorkSize.x - fs * 7), std::min(fs * 44, vp->WorkSize.y - fs * 6)),
                             ImGuiCond_FirstUseEver);
    ImGui::SetNextWindowPos(ImVec2(vp->WorkPos.x + fs * 6, vp->WorkPos.y + fs * 5), ImGuiCond_FirstUseEver);
    if (!ImGui::Begin("Suppression###suppress", &supOpen_, ImGuiWindowFlags_NoSavedSettings)) {
        ImGui::End();
        return;
    }
    if (!file_) {
        ImGui::TextDisabled("Open a file first. Suppression works on the file viewer's data.");
        ImGui::End();
        return;
    }

    // --- the scope, and the scan ---
    labelled("Scope");
    ImGui::SetNextItemWidth(emW(19));
    ImGui::Combo("##supscope", &supScope_, kScopeNames, IM_ARRAYSIZE(kScopeNames));
    ImGui::SetItemTooltip("Where to look for signals: the time range of the view (full band), the channel\n"
                          "filter's band in the view, between the time markers, or the whole loaded segment.\n"
                          "The export suppresses the signals found in the scope.");
    SuppressScanReq q;
    std::string why;
    const bool haveScope = suppressScanReq(q, why);
    if (haveScope) {
        ImGui::SameLine();
        ImGui::TextDisabled("%s to %s (%s), %s", fmtSI(q.s0 / fs_, "s", 7).c_str(), fmtSI(q.s1 / fs_, "s", 7).c_str(),
                            fmtSI((q.s1 - q.s0) / fs_, "s", 4).c_str(),
                            q.bandHi > q.bandLo ? (fmtSI(q.bandLo, "Hz", 8) + " to " + fmtSI(q.bandHi, "Hz", 8)).c_str()
                                                : "full band");
        if (!supHold_) supScanWorker_->submit(q);
    }
    supStale_ = supScan_ && haveScope && !(supScan_->req == q);
    if (ImGui::CollapsingHeader("Detection settings")) {
        DetectParams& p = supDetect_;
        labelled("FFT size");
        int nf = p.nfft;
        if (nfftCombo("##supdnfft", nf)) p.nfft = nf;
        ImGui::SetItemTooltip("The frequency resolution of the scan: the rate / this");
        ImGui::SameLine();
        labelled("Time resolution");
        optionalSI("##supdres", p.resolutionS, "s", 9, "auto");
        ImGui::SetItemTooltip("The time of one row of the spectrogram. Empty: the scope in up to 2048 rows");
        ImGui::SameLine();
        ImGui::Checkbox("Auto threshold##supdauto", &p.autoThreshold);
        ImGui::SameLine();
        labelled(p.autoThreshold ? "Over the noise" : "Threshold");
        InputSI("##supdthr", &p.thresholdDb, "dB", emW(7), 4);
        labelled("Join gaps");
        optionalSI("##supdgt", p.gapS, "s", 8, "2 rows");
        ImGui::SameLine();
        optionalSI("##supdgf", p.gapHz, "Hz", 8, "3 bins");
        ImGui::SetItemTooltip("Parts of a signal that are this close in time and in frequency are one signal");
        ImGui::SameLine();
        labelled("Min BW");
        optionalSI("##supdmbw", p.minBwHz, "Hz", 8, "none");
        ImGui::SameLine();
        labelled("Min duration");
        optionalSI("##supdmdur", p.minDurS, "s", 8, "none");
    }

    // --- the rules ---
    const Detection* sel = supScan_ && supSel_ >= 0 && supSel_ < (int)supScan_->detect.sig.size()
                               ? &supScan_->detect.sig[(size_t)supSel_]
                               : nullptr;
    if (ImGui::BeginTable("##suprules", 4, ImGuiTableFlags_SizingFixedFit)) {
        struct RuleUi {
            const char* name;
            SuppressRange* r;
            const char* unit;
            const char* tip;
        };
        const RuleUi rules[] = {
            {"Center frequency", &supRules_.freq, "Hz", "The power-weighted center of the signal"},
            {"Bandwidth", &supRules_.bw, "Hz", "The width of the signal's box"},
            {"Duration", &supRules_.dur, "s", "The length of the signal's box"},
            {"Power", &supRules_.power, "dBFS", "The mean power of the signal"},
            {"SNR", &supRules_.snr, "dB", "The mean of its cells over the noise floor"},
            {"Start time", &supRules_.time, "s", "The signal starts in this range (file time)"},
            {"Spectral kurtosis", &supRules_.sk, nullptr,
             "How the power of the signal's cells varies from FFT to FFT: about 0 for a constant\n"
             "envelope (a carrier, FM, a chirp), about 1 for a signal like noise (OFDM, spread\n"
             "spectrum), over 1 for pulses or on-off bursts. A signal with no value (rows of one FFT)\n"
             "does not match"},
        };
        for (const RuleUi& u : rules) {
            ImGui::TableNextRow();
            ImGui::TableNextColumn();
            ImGui::PushID(u.name);
            ImGui::Checkbox(u.name, &u.r->on);
            ImGui::SetItemTooltip("%s. On: only the signals with this value in the range match.", u.tip);
            ImGui::BeginDisabled(!u.r->on);
            ImGui::TableNextColumn();
            auto input = [&](const char* id, double* v) {
                if (u.unit) {
                    InputSI(id, v, u.unit, emW(12), 6);
                } else {
                    ImGui::SetNextItemWidth(emW(12));
                    ImGui::InputDouble(id, v, 0, 0, "%.3g");
                }
            };
            input("##lo", &u.r->lo);
            ImGui::TableNextColumn();
            ImGui::TextUnformatted("to");
            ImGui::TableNextColumn();
            input("##hi", &u.r->hi);
            ImGui::EndDisabled();
            ImGui::PopID();
        }
        ImGui::EndTable();
    }
    ImGui::SameLine(0, fs * 1.5f);
    ImGui::BeginGroup();
    ImGui::BeginDisabled(!sel);
    if (ImGui::Button("Rules from the selected signal...")) {
        supFillFor_ = supSel_;
        supFillOpen_ = true;
    }
    ImGui::EndDisabled();
    ImGui::SetItemTooltip("Set the rules from the selected signal: each chosen parameter within +/- a percentage\n"
                          "of its value (power and SNR: +/- dB). Or right-click a signal in the list or on a picture.");
    if (ImGui::Button("Clear the rules")) supRules_ = SuppressRules();
    ImGui::SetItemTooltip("No rule: every signal found matches");
    ImGui::Checkbox("Highlight on the waterfall", &supHighlight_);
    ImGui::Checkbox("Show the other signals", &supShowOthers_);
    ImGui::SetItemTooltip("The signals that do not match, as thin boxes on the pictures");
    ImGui::EndGroup();

    // --- the suppression ---
    ImGui::Separator();
    int mode = supSuppress_ ? 1 : 0;
    ImGui::RadioButton("Search and highlight", &mode, 0);
    ImGui::SetItemTooltip("Find and show the matches, change nothing");
    ImGui::SameLine();
    ImGui::RadioButton("Suppress", &mode, 1);
    ImGui::SetItemTooltip("Attenuate the matches: the pictures show the result, and Export writes it");
    supSuppress_ = mode == 1;
    ImGui::BeginDisabled(!supSuppress_);
    ImGui::SameLine(0, fs);
    const bool adaptive = suppressAdaptive(supParams_.method);
    ImGui::SetNextItemWidth(emW(11));
    const char* methods[] = {"Fixed", "Adaptive", "Cancel"};
    ImGui::Combo("##supmethod", &supParams_.method, methods, IM_ARRAYSIZE(methods));
    ImGui::SetItemTooltip("Fixed: every cell of a match gets the attenuation; noise in the box goes too.\n"
                          "Adaptive: a Wiener-type gain takes each cell down to the local noise floor, and\n"
                          "no further than the attenuation. Strong signals go, the noise in the box stays,\n"
                          "and the cells under twice the noise are not changed.\n"
                          "Cancel: subtracts a tone or a chirp fitted to each match, block by block (it\n"
                          "follows a carrier that drifts), then Adaptive on what is left. The noise under\n"
                          "the signal is kept. For carriers and chirps, not for modulated signals.\n"
                          "The quick picture shows Adaptive; True render shows the cancellation.");
    ImGui::SameLine();
    bool full = supParams_.attenuationDb >= kSuppressFullDb;
    float att = (float)std::min(supParams_.attenuationDb, 100.0);
    ImGui::BeginDisabled(full);
    ImGui::SetNextItemWidth(emW(16));
    if (ImGui::SliderFloat("##supatt", &att, 0.f, 100.f, full ? "removed" : "%.0f dB")) supParams_.attenuationDb = att;
    ImGui::SetItemTooltip(adaptive ? "The most that a cell is attenuated (Ctrl+click to type a value)"
                                   : "How much the matches are attenuated (Ctrl+click to type a value)");
    ImGui::EndDisabled();
    ImGui::SameLine();
    if (ImGui::Checkbox("Remove", &full)) supParams_.attenuationDb = full ? kSuppressFullDb : 40;
    ImGui::SetItemTooltip("Remove the matches entirely (no attenuation limit)");
    ImGui::SameLine();
    ImGui::BeginDisabled(adaptive);
    bool fillShown = adaptive || supParams_.noiseFill;
    if (ImGui::Checkbox("Noise fill", &fillShown) && !adaptive) supParams_.noiseFill = fillShown;
    ImGui::EndDisabled();
    ImGui::SetItemTooltip(adaptive ? "Adaptive and Cancel always put back the noise that they take away"
                                   : "Put noise at the local noise floor where a signal was taken away,\n"
                                     "so that the box does not show as a hole");
    ImGui::SameLine();
    ImGui::Checkbox("Signal shape", &supParams_.shaped);
    ImGui::SetItemTooltip("On: suppress only the cells of each match that the scan found over the threshold\n"
                          "(grown by one cell and the margin, with the ramp around them). A chirp, a hopper or a\n"
                          "drifting carrier then keeps the data in the rest of its box.\n"
                          "Off: suppress the whole box of each match.");
    ImGui::SameLine();
    ImGui::Checkbox("Interpolate", &supParams_.interpolate);
    ImGui::SetItemTooltip("For impulses: a match at least half the band wide and at most %d samples long\n"
                          "(%s at this rate) is cut out in the whole band. Its samples are predicted from\n"
                          "the samples on each side (AR models, Burg), so carriers go on through it. The\n"
                          "quick picture shows the method; True render shows the interpolation.",
                          (int)kSuppressMaxGap, fmtSI((double)kSuppressMaxGap / std::max(1.0, fs_), "s", 3).c_str());
    labelled("Margin");
    optionalSI("##supmt", supParams_.marginS, "s", 8, "0 s");
    ImGui::SameLine();
    optionalSI("##supmf", supParams_.marginHz, "Hz", 8, "0 Hz");
    ImGui::SetItemTooltip("Added on each side of each box, at the full attenuation");
    ImGui::SameLine();
    labelled("Ramp");
    optionalSI("##suprt", supParams_.rampS, "s", 8, "auto");
    ImGui::SameLine();
    optionalSI("##suprf", supParams_.rampHz, "Hz", 8, "auto");
    ImGui::SetItemTooltip("The raised-cosine taper outside the box, from the attenuation back to nothing.\n"
                          "Longer and wider ramps change the data around a box more gently.\n"
                          "Auto: one STFT window in time, two bins in frequency.");
    ImGui::SameLine();
    labelled("STFT");
    nfftCombo("##supnfft", supParams_.nfft, true);
    if (supParams_.nfft > 0)
        ImGui::SetItemTooltip("The FFT size of the suppression: larger cuts narrower in frequency,\n"
                              "smaller cuts shorter in time. Bin %s at this rate.",
                              fmtSI(fs_ / supParams_.nfft, "Hz", 4).c_str());
    else
        ImGui::SetItemTooltip("The FFT size of the suppression: larger cuts narrower in frequency,\n"
                              "smaller cuts shorter in time. Auto: a size for each box, near\n"
                              "rate x sqrt(duration / bandwidth), 64 to 65536.");
    ImGui::EndDisabled();

    // --- the matches, the counts and the export ---
    updateSuppressMatches();
    if (supSuppress_ && supRenderOn_ && supScan_ && supScan_->err.empty() && !supBoxes_.empty()) {
        SuppressRenderReq rq;
        rq.scan = supScan_->req;
        rq.geom = supScan_->geom;
        rq.boxes = supBoxes_;
        rq.params = supParams_;
        supRenderWorker_->submit(rq);
    }
    const size_t found = supScan_ ? supScan_->detect.sig.size() : 0;
    if (!haveScope) ImGui::TextColored(kColWarn, "%s", why.c_str());
    else if (supScanWorker_->busy() && (!supScan_ || supStale_)) {
        const float pr = supScanWorker_->progress();
        ImGui::ProgressBar(pr < 0 ? 0.f : pr, ImVec2(fs * 12, 0), "Scanning...");
    } else if (supScan_ && !supScan_->err.empty()) {
        ImGui::TextColored(kColErr, "%s", supScan_->err.c_str());
    }
    if (supScan_ && supScan_->err.empty()) {
        const DetectRes& d = supScan_->detect;
        ImGui::Text("Detected %zu%s   Matched %zu   %s %zu", found, d.truncated ? "+" : "", supMatch_.size(),
                    supSuppress_ ? "Suppressed" : "Suppressed (Search mode)", supSuppress_ ? supMatch_.size() : (size_t)0);
        ImGui::SetItemTooltip("Detected: the signals in the scope. Matched: those the rules select.\n"
                              "Suppressed: the matches that the after picture and the export attenuate.");
        ImGui::SameLine(0, fs);
        ImGui::TextDisabled("noise %s, threshold %s, RBW %s", dbText(d.noiseDb, "dBFS/bin").c_str(),
                            dbText(d.thresholdDb, "dBFS/bin").c_str(), fmtSI(d.rbwHz, "Hz", 3).c_str());
    }
    // The result in numbers, from the true render when it is for these settings.
    if (supSuppress_ && supScan_ && supScan_->err.empty() && !supBoxes_.empty() && supRender_ &&
        supRender_->err.empty()) {
        SuppressRenderReq want;
        want.scan = supScan_->req;
        want.geom = supScan_->geom;
        want.boxes = supBoxes_;
        want.params = supParams_;
        const SuppressRenderRes& rr = *supRender_;
        if (rr.req == want && rr.inCells > 0) {
            auto z = [](double v, double q) { return std::fabs(v) < q ? 0.0 : v; };  // no "-0.00"
            ImGui::Text("In the boxes: %+.1f dB, now %+.1f dB over the noise.   Outside: %+.2f dB (largest cell %.2f dB)",
                        z(rr.inChangeDb, 0.05), z(rr.inOverNoiseDb, 0.05), z(rr.outChangeDb, 0.005), rr.outMaxDb);
            ImGui::SetItemTooltip("From the rendered spectrogram, cell by cell (one row by one bin):\n"
                                  "In the boxes: the power of the cells inside the boxes after, over before, and\n"
                                  "their mean power over the noise floor (0 dB: down to the noise).\n"
                                  "Outside: the cells that no box, ramp or window reaches (0 dB: unchanged).\n"
                                  "The largest cell can change a little where a strong signal's side lobes went away.");
        } else if (rr.req == want) {
            ImGui::TextDisabled("The boxes are smaller than one cell of the scan: no numbers.");
        }
    }
    if (supStale_ && supHold_) {
        ImGui::TextColored(kColWarn, "This list is for the scope before you selected a signal.");
        ImGui::SameLine();
        if (ImGui::SmallButton("Update")) supHold_ = false;
    }
    ImGui::BeginDisabled(!supScan_ || !supScan_->err.empty());
    if (ImGui::Button("Export...")) {
        // The scope's time range, full band: the export window confirms the name and the format.
        exT0_ = (double)supScan_->req.s0 / fs_;
        exT1_ = (double)supScan_->req.s1 / fs_;
        exFullBand_ = true;
        exSuppress_ = supSuppress_;
        exPathAuto_ = true;
        exPlanAt_ = 0;
        exMsg_.clear();
        exOpen_ = true;
    }
    ImGui::EndDisabled();
    ImGui::SetItemTooltip("Write the scope's time range, full band, to a new file with the matches suppressed.\n"
                          "The Export region window opens to choose the name and the file type; you can change\n"
                          "the range there. Only the signals found in this scope are suppressed.");
    ImGui::SameLine();
    ImGui::BeginDisabled(supMatch_.empty());
    if (ImGui::Button("Add as bookmarks##supbm")) {
        const size_t n = std::min<size_t>(supMatch_.size(), 1000);
        for (size_t k = 0; k < n; ++k) {
            const Detection& u = supScan_->detect.sig[(size_t)supMatch_[k]];
            char name[80];
            snprintf(name, sizeof name, "Match %zu @ %s", k + 1, fmtSI(u.fCenter, "Hz", 7).c_str());
            bookmarks_.push_back({name, u.t0, u.t1});
        }
        status_ = "Added " + std::to_string(n) + " match bookmarks" + (supMatch_.size() > n ? " (the first 1000)" : "");
    }
    ImGui::EndDisabled();
    ImGui::SetItemTooltip("A bookmark for the time of each match (the first 1000)");
    ImGui::SameLine(0, fs);
    labelled("Show");
    ImGui::SetNextItemWidth(emW(16));
    ImGui::Combo("##suplayout", &supLayout_, kLayoutNames, IM_ARRAYSIZE(kLayoutNames));
    ImGui::SameLine();
    ImGui::Checkbox("True render", &supRenderOn_);
    ImGui::SetItemTooltip("On: after the instant estimate, the after picture is made from the suppressed\n"
                          "samples (as the export writes them). Off: the estimate only (faster on long scopes).");
    if (supRenderWorker_->busy()) {
        ImGui::SameLine();
        const float pr = supRenderWorker_->progress();
        ImGui::ProgressBar(pr < 0 ? 0.f : pr, ImVec2(fs * 8, 0), "Rendering");
    }

    // --- the list and the pictures ---
    if (!supScan_ || !supScan_->err.empty()) {
        ImGui::End();
        return;
    }
    const DetectRes& d = supScan_->detect;
    if (supFitFor_ != supScan_.get()) {  // a new scan: show all of it
        supFitFor_ = supScan_.get();
        supLinkT0_ = d.tLo;
        supLinkT1_ = d.tHi;
        supLinkF0_ = d.fLo;
        supLinkF1_ = d.fHi;
    }
    const float h = ImGui::GetContentRegionAvail().y;
    const float w = ImGui::GetContentRegionAvail().x;
    const float sp = ImGui::GetStyle().ItemSpacing.x;
    const float listW = std::min(w * 0.45f, fs * 40);
    auto select = [&](int i) {
        supSel_ = i;
        supHold_ = true;
        const Detection& u = d.sig[(size_t)i];
        const double m = std::max(0.1 * u.duration(), d.rowS);
        setView(u.t0 - m, u.t1 + m);
    };
    auto skOf = [&](int i) {
        return i < (int)supScan_->shapes.size() && supScan_->shapes[(size_t)i] ? supScan_->shapes[(size_t)i]->sk : NAN;
    };
    // The rules' result is a word as well as the row's tint (WCAG 1.4.1), the
    // word the waterfall puts on the match.
    const char* matchWord = supSuppress_ ? "suppress" : "match";
    if (ImGui::BeginTable("##supsig", 8,
                          ImGuiTableFlags_ScrollX | ImGuiTableFlags_ScrollY | ImGuiTableFlags_RowBg |
                              ImGuiTableFlags_BordersInnerV | ImGuiTableFlags_SizingFixedFit,
                          ImVec2(listW, h))) {
        ImGui::TableSetupScrollFreeze(1, 1);
        for (const char* c : {"#", "Rules", "Start", "Center", "BW", "Power", "SNR", "SK"}) ImGui::TableSetupColumn(c);
        ImGui::TableHeadersRow();
        ImGuiListClipper clip;
        clip.Begin((int)d.sig.size());
        while (clip.Step()) {
            for (int i = clip.DisplayStart; i < clip.DisplayEnd; ++i) {
                const Detection& u = d.sig[(size_t)i];
                const bool m = i < (int)supIsMatch_.size() && supIsMatch_[(size_t)i];
                ImGui::TableNextRow();
                if (m) ImGui::TableSetBgColor(ImGuiTableBgTarget_RowBg1, IM_COL32(255, 80, 200, 45));
                ImGui::TableNextColumn();
                char id[32];
                snprintf(id, sizeof id, "%d##s%d", i + 1, i);
                if (ImGui::Selectable(id, supSel_ == i, ImGuiSelectableFlags_SpanAllColumns)) select(i);
                if (ImGui::IsItemClicked(ImGuiMouseButton_Right)) {
                    supSel_ = i;
                    supFillFor_ = i;
                    supFillOpen_ = true;
                }
                if (ImGui::IsItemHovered())
                    ImGui::SetTooltip("%s\n%s to %s, %s\nClick to show it in the viewer; right-click to set the rules from it",
                                      m ? (supSuppress_ ? "Matches: suppressed" : "Matches") : "Does not match",
                                      fmtSI(u.t0, "s", 7).c_str(), fmtSI(u.t1, "s", 7).c_str(),
                                      fmtSI(u.duration(), "s", 4).c_str());
                ImGui::TableNextColumn();
                if (m) ImGui::TextUnformatted(matchWord);
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.t0, "s", 6).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.fCenter, "Hz", 7).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.bw(), "Hz", 3).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(dbText(u.powerDb, "").c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(dbText(u.snrDb, "").c_str());
                ImGui::TableNextColumn();
                if (const double sk = skOf(i); std::isfinite(sk)) ImGui::Text("%.2f", sk);
                else ImGui::TextDisabled("-");
                if (ImGui::IsItemHovered())
                    ImGui::SetTooltip("The spectral kurtosis: about 0 for a constant envelope, 1 for noise-like,\n"
                                      "over 1 for pulses");
            }
        }
        ImGui::EndTable();
    }
    ImGui::SameLine();
    const float pw = w - listW - sp;
    if (supLayout_ == 0) {
        const float half = (pw - sp) / 2;
        drawSuppressPicture("Before##supb", false, half, h);
        ImGui::SameLine();
        drawSuppressPicture("After##supa", true, half, h);
    } else {
        drawSuppressPicture(supLayout_ == 1 ? "Before##supb1" : "After##supa1", supLayout_ == 2, pw, h);
    }
    drawSuppressFillPopup();
    ImGui::End();
}

// "Rules from a signal": the rules from supFillFor_, each chosen parameter
// within +/- supFill_.pct % (power and SNR: +/- supFill_.db dB).
void App::drawSuppressFillPopup() {
    const char* popup = "Rules from a signal##supfill";
    if (supFillOpen_) {
        ImGui::OpenPopup(popup);
        supFillOpen_ = false;
    }
    if (!ImGui::BeginPopup(popup)) return;
    const std::vector<Detection>* sig = supScan_ ? &supScan_->detect.sig : nullptr;
    if (!sig || supFillFor_ < 0 || supFillFor_ >= (int)sig->size()) {  // a new scan came in
        ImGui::CloseCurrentPopup();
        ImGui::EndPopup();
        return;
    }
    const Detection& u = (*sig)[(size_t)supFillFor_];
    const double sk = supFillFor_ < (int)supScan_->shapes.size() && supScan_->shapes[(size_t)supFillFor_]
                          ? supScan_->shapes[(size_t)supFillFor_]->sk
                          : NAN;
    ImGui::Text("Signal %d", supFillFor_ + 1);
    ImGui::TextDisabled("%s, %s wide, %s long, %s, SNR %s", fmtSI(u.fCenter, "Hz", 8).c_str(), fmtSI(u.bw(), "Hz", 4).c_str(),
                        fmtSI(u.duration(), "s", 4).c_str(), dbText(u.powerDb, "dBFS").c_str(), dbText(u.snrDb, "dB").c_str());
    ImGui::Separator();
    SuppressFill& f = supFill_;
    labelled("+/-");
    ImGui::SetNextItemWidth(emW(8));
    ImGui::InputDouble("%##supfpct", &f.pct, 1, 5, "%.3g");
    f.pct = std::clamp(std::isfinite(f.pct) ? f.pct : 5.0, 0.0, 1000.0);
    ImGui::SetItemTooltip("Of each value: 5 %% of a 100 MHz center is +/- 5 MHz");
    SuppressRules preview = supRules_;
    suppressRulesFrom(u, f, preview, sk);
    // A check box and the range that it gives.
    auto item = [&](const char* name, bool& on, const SuppressRange& g, const char* unit, int sig) {
        ImGui::Checkbox(name, &on);
        ImGui::SameLine(emW(17));
        if (on) ImGui::TextDisabled("%s to %s", fmtSI(g.lo, unit, sig).c_str(), fmtSI(g.hi, unit, sig).c_str());
        else ImGui::TextDisabled("(as it is)");
    };
    item("Center frequency##supf1", f.freq, preview.freq, "Hz", 9);
    item("Bandwidth##supf2", f.bw, preview.bw, "Hz", 5);
    item("Duration##supf3", f.dur, preview.dur, "s", 5);
    item("Start time##supf4", f.time, preview.time, "s", 7);
    labelled("+/-");
    ImGui::SetNextItemWidth(emW(8));
    ImGui::InputDouble("dB##supfdb", &f.db, 0.5, 3, "%.3g");
    f.db = std::clamp(std::isfinite(f.db) ? f.db : 3.0, 0.0, 200.0);
    ImGui::SetItemTooltip("Power and SNR are in dB, where a percentage has no meaning");
    auto itemDb = [&](const char* name, bool& on, const SuppressRange& g) {
        ImGui::Checkbox(name, &on);
        ImGui::SameLine(emW(17));
        if (on) ImGui::TextDisabled("%.1f to %.1f dB", g.lo, g.hi);
        else ImGui::TextDisabled("(as it is)");
    };
    itemDb("Power##supf5", f.power, preview.power);
    itemDb("SNR##supf6", f.snr, preview.snr);
    labelled("+/-");
    ImGui::SetNextItemWidth(emW(8));
    ImGui::InputDouble("##supfsk", &f.skTol, 0.05, 0.2, "%.3g");
    f.skTol = std::clamp(std::isfinite(f.skTol) ? f.skTol : 0.3, 0.0, 100.0);
    ImGui::SetItemTooltip("For the spectral kurtosis (no unit)");
    ImGui::BeginDisabled(!std::isfinite(sk));
    ImGui::Checkbox("Spectral kurtosis##supf7", &f.sk);
    ImGui::EndDisabled();
    ImGui::SameLine(emW(17));
    if (!std::isfinite(sk)) ImGui::TextDisabled("(none: rows of one FFT)");
    else if (f.sk) ImGui::TextDisabled("%.2f to %.2f", preview.sk.lo, preview.sk.hi);
    else ImGui::TextDisabled("(as it is)");
    ImGui::TextDisabled("The rules that are not checked stay as they are.");
    const bool any = f.freq || f.bw || f.dur || f.time || f.power || f.snr || (f.sk && std::isfinite(sk));
    ImGui::BeginDisabled(!any);
    if (ImGui::Button("Set the rules")) {
        supRules_ = preview;
        status_ = "Rules set from signal " + std::to_string(supFillFor_ + 1);
        ImGui::CloseCurrentPopup();
    }
    ImGui::EndDisabled();
    ImGui::SameLine();
    if (ImGui::Button("Cancel") || ImGui::IsKeyPressed(ImGuiKey_Escape)) ImGui::CloseCurrentPopup();
    ImGui::EndPopup();
}

// ---------------------------------------------------------------------------
// The session (issue #76)
// ---------------------------------------------------------------------------
JsonValue App::suppressionToJson() const {
    auto b = [](bool v) { return std::string(v ? "true" : "false"); };
    const std::string j = "{\"open\": " + b(supOpen_) + ", \"scope\": " + jsonQuote(kScopeKeys[std::clamp(supScope_, 0, 3)]) +
                          ", \"suppress\": " + b(supSuppress_) + ", \"highlight\": " + b(supHighlight_) +
                          ", \"show_others\": " + b(supShowOthers_) + ", \"render\": " + b(supRenderOn_) +
                          ", \"layout\": " + std::to_string(supLayout_) + ", \"fill\": {\"pct\": " +
                          jsonNumber(supFill_.pct) + ", \"db\": " + jsonNumber(supFill_.db) + ", \"freq\": " +
                          b(supFill_.freq) + ", \"bw\": " + b(supFill_.bw) + ", \"duration\": " + b(supFill_.dur) +
                          ", \"start\": " + b(supFill_.time) + ", \"power\": " + b(supFill_.power) + ", \"snr\": " +
                          b(supFill_.snr) + ", \"sk\": " + b(supFill_.sk) + ", \"sk_tol\": " + jsonNumber(supFill_.skTol) + "}" +
                          ", \"settings\": " + suppressToJson(supDetect_, supRules_, supParams_) + "}";
    JsonValue v;
    std::string err;
    if (!parseJson(j, v, err)) LOG_ERROR("suppress", "session state is not JSON: %s", err.c_str());
    return v;
}

void App::suppressionFromJson(const JsonValue& v) {
    if (v.type != JsonValue::Type::Object) return;
    supOpen_ = v.boolean("open");
    supScope_ = 0;
    for (int i = 0; i < 4; ++i)
        if (v.string("scope") == kScopeKeys[i]) supScope_ = i;
    supSuppress_ = v.boolean("suppress", true);
    supHighlight_ = v.boolean("highlight", true);
    supShowOthers_ = v.boolean("show_others", true);
    supRenderOn_ = v.boolean("render", true);
    const double l = v.number("layout", 0);
    supLayout_ = std::isfinite(l) ? std::clamp((int)l, 0, 2) : 0;
    if (const JsonValue* o = v.get("fill"); o && o->type == JsonValue::Type::Object) {
        const SuppressFill def;
        const double pct = o->number("pct", def.pct), db = o->number("db", def.db);
        supFill_.pct = std::isfinite(pct) ? std::clamp(pct, 0.0, 1000.0) : def.pct;
        supFill_.db = std::isfinite(db) ? std::clamp(db, 0.0, 200.0) : def.db;
        supFill_.freq = o->boolean("freq", def.freq);
        supFill_.bw = o->boolean("bw", def.bw);
        supFill_.dur = o->boolean("duration", def.dur);
        supFill_.time = o->boolean("start", def.time);
        supFill_.power = o->boolean("power", def.power);
        supFill_.snr = o->boolean("snr", def.snr);
        supFill_.sk = o->boolean("sk", def.sk);
        const double st = o->number("sk_tol", def.skTol);
        supFill_.skTol = std::isfinite(st) ? std::clamp(st, 0.0, 100.0) : def.skTol;
    }
    if (const JsonValue* s = v.get("settings")) {
        std::string err;
        if (!suppressFromJson(*s, supDetect_, supRules_, supParams_, err))
            LOG_WARN("suppress", "the session's suppression settings are not used: %s", err.c_str());
    }
}
