// The Analysis window (issue #111, "Signal analysis" in docs/MANUAL.md): one
// tab for each kind in src/dsp/analysis.h. File mode only. Every tab uses the
// same input: a region of the file (the view, the time markers, a bookmark or
// the segment) through the channel filter of the viewer (or the full band).
// The open tab's calculation runs on its own worker; each tab keeps its last
// result, so a tab shows again at once.

#include <algorithm>
#include <cfloat>
#include <climits>
#include <cmath>
#include <cstring>

#include "app/app.h"
#include "app/platform_window.h"
#include "common/log.h"
#include "common/os.h"
#include "dsp/detect.h"
#include "io/recorder.h"
#include "dsp/identify.h"
#include "io/sigmf_annotate.h"

namespace {
const ImVec4 kColA(0.6f, 0.85f, 1.f, 1.f);
const ImVec4 kColB(0.9f, 0.4f, 0.3f, 0.8f);
const ImVec4 kColC(0.5f, 0.9f, 0.5f, 0.8f);
const ImVec4 kColCursor(1.f, 0.35f, 0.35f, 0.7f);
const char* kRegionNames[] = {"View", "Time markers", "Bookmark", "Whole segment"};
const char* const kBitViews[] = {"text", "hex", "raster"};  // the session's names
constexpr int kMaxRowBits = 4096;
const int kNffts[] = {256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576};

float emW(float chars) { return ImGui::GetFontSize() * chars * 0.55f + ImGui::GetStyle().FramePadding.x * 2; }

bool nfftCombo(const char* id, int& n) {
    char cur[32];
    snprintf(cur, sizeof cur, "%d", n);
    ImGui::SetNextItemWidth(emW(9));
    bool ch = false;
    if (ImGui::BeginCombo(id, cur)) {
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

bool windowCombo(const char* id, int& w) {
    ImGui::SetNextItemWidth(emW(15));
    bool ch = false;
    if (ImGui::BeginCombo(id, windowName((WindowType)w))) {
        for (int i = 0; i < (int)WindowType::Count; ++i)
            if (ImGui::Selectable(windowName((WindowType)i), i == w)) {
                w = i;
                ch = true;
            }
        ImGui::EndCombo();
    }
    return ch;
}

template <class E>
bool enumCombo(const char* id, int& v, int count, const char* (*name)(E), float width = 12) {
    ImGui::SetNextItemWidth(emW(width));
    bool ch = false;
    if (ImGui::BeginCombo(id, name((E)v))) {
        for (int i = 0; i < count; ++i)
            if (ImGui::Selectable(name((E)i), i == v)) {
                v = i;
                ch = true;
            }
        ImGui::EndCombo();
    }
    return ch;
}

void labelled(const char* text) {
    ImGui::AlignTextToFramePadding();
    ImGui::TextUnformatted(text);
    ImGui::SameLine(0, ImGui::GetStyle().ItemInnerSpacing.x);
}

// A row of the readout table: name, value.
void readout(const char* name, const std::string& value, const char* tip = nullptr) {
    ImGui::TableNextRow();
    ImGui::TableNextColumn();
    ImGui::TextUnformatted(name);
    if (tip) ImGui::SetItemTooltip("%s", tip);
    ImGui::TableNextColumn();
    ImGui::TextUnformatted(value.c_str());
}
std::string dbText(double v, const char* unit) {
    if (!std::isfinite(v)) return "-";
    char b[48];
    snprintf(b, sizeof b, "%.2f %s", v, unit);
    return b;
}
std::string numText(double v, const char* fmt) {
    if (!std::isfinite(v)) return "-";
    char b[48];
    snprintf(b, sizeof b, fmt, v);
    return b;
}

// A value where 0 means "not set" (an empty box with the hint).
void optionalSI(const char* id, double& v, const char* unit, float chars, const char* hint) {
    double x = v > 0 ? v : -1;
    if (InputSIOptional(id, &x, unit, emW(chars), hint)) v = x > 0 ? x : 0;
}

// The range of the finite values of v, with a margin of `pad` (for a plot
// that is fitted once for each result, and then pans and zooms freely).
void finiteRange(const std::vector<double>& v, double pad, double& lo, double& hi) {
    lo = INFINITY;
    hi = -INFINITY;
    for (double x : v)
        if (std::isfinite(x)) {
            lo = std::min(lo, x);
            hi = std::max(hi, x);
        }
    if (!(hi >= lo)) lo = hi = 0;
    lo -= pad;
    hi += pad;
}

bool fileExists(const std::string& p) { return os::exists(p); }
}  // namespace

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------
void App::openAnalysis(int kind) {
    anOpen_ = true;
    if (kind >= 0 && kind < kAnaKinds) anTabWant_ = kind;
}

bool App::setAnalysisOptions(const std::string& list, std::string& err) {
    AnaReq r = anReq_;
    r.reg.src.fs = fs_;
    // cursors=0|1 (the symbol cursors in the viewer) and bits=text|hex|raster (the
    // view of the bits on the Demodulation tab) are the window's, not settings of a tab.
    std::string rest;
    size_t a = 0;
    while (a <= list.size()) {
        size_t e = list.find(',', a);
        if (e == std::string::npos) e = list.size();
        const std::string kv = list.substr(a, e - a);
        if (kv.rfind("cursors=", 0) == 0) {
            anViewerCursors_ = kv.substr(8) != "0";
        } else if (kv.rfind("bits=", 0) == 0) {  // the bits on the Demodulation tab: text, hex or raster
            int k = 0;
            while (k < 3 && kv.substr(5) != kBitViews[k]) ++k;
            if (k == 3) {
                err = "bits wants text, hex or raster (got '" + kv.substr(5) + "')";
                return false;
            }
            anBitsView_ = k;
        } else if (!kv.empty()) {
            rest += (rest.empty() ? "" : ",") + kv;
        }
        a = e + 1;
    }
    if (!anaSetOptions(r, rest, err)) return false;
    anReq_ = r;
    anMaxSamples_ = (double)r.reg.maxSamples;
    return true;
}

bool App::analysisBusy() const { return anWorker_ && anWorker_->busy(); }

void App::pollAnalysis() {
    if (!anWorker_) return;
    while (auto r = anWorker_->take()) {
        // A job that ran while a new file or format opened is for the old one.
        const Source& rs = r->req.reg.src;
        if (rs.file != file_ || !(rs.fp == fp_) || rs.fs != fs_ || rs.fc != fc_) continue;
        const int k = (int)r->req.kind;
        if (k >= 0 && k < kAnaKinds) anRes_[k] = r;
        if (r->req.kind == AnaKind::Detect) anDetSel_ = -1;
        if (r->req.kind == AnaKind::Identify) anIdentSel_ = 0;
        // A new result can have the address of an old one.
        for (AnTex& t : anTex_) t.key = nullptr;
        anBitsFor_ = nullptr;
        anRaster_.res = nullptr;
        std::fill(std::begin(anFitFor_), std::end(anFitFor_), nullptr);
        if (!r->err.empty()) LOG_DEBUG("analysis", "%s: %s", anaKindName(r->req.kind), r->err.c_str());
        else LOG_DEBUG("analysis", "%s: %lld samples in %.0f ms", anaKindName(r->req.kind), (long long)r->used, r->seconds * 1e3);
    }
}

void App::clearAnalysis() {
    for (auto& r : anRes_) r.reset();
    anBitsFor_ = nullptr;
    anPulseSel_ = -1;
    anDetSel_ = -1;
    anDetHold_ = anDemHold_ = false;
    anSymSel_ = -1;
    if (anWorker_) anWorker_->invalidate();
}

// The region and the channel, from the window's settings. False (and why)
// when there is no region.
bool App::analysisRegion(AnaRegion& g, std::string& why) const {
    g = AnaRegion();
    if (!file_) {
        why = "Open a file first.";
        return false;
    }
    g.src.file = file_;
    g.src.fp = fp_;
    g.src.fs = fs_;
    g.src.fc = fc_;
    double t0 = tmin_, t1 = tmax_;
    switch (anRegion_) {
        case 1:
            if (!tMarkers_) {
                why = "Turn on the time markers (View > Time markers, or T), and put them on the signal.";
                return false;
            }
            t0 = std::min(tm1_, tm2_);
            t1 = std::max(tm1_, tm2_);
            break;
        case 2:
            if (anBookmark_ < 0 || anBookmark_ >= (int)bookmarks_.size()) {
                why = "There is no bookmark. Add one with the bookmark button (or B), or select a bookmark.";
                return false;
            }
            t0 = bookmarks_[anBookmark_].t0;
            t1 = bookmarks_[anBookmark_].t1;
            break;
        case 3:
            t0 = tBegin();
            t1 = tEnd();
            break;
        default: break;
    }
    g.s0 = std::clamp<int64_t>((int64_t)std::floor(t0 * fs_), segS0_, segS1_);
    g.s1 = std::clamp<int64_t>((int64_t)std::ceil(t1 * fs_), segS0_, segS1_);
    if (anUseChan_ && demod_.chanEnable) {
        g.chanEnable = true;
        g.chanOffset = demod_.chanOffset;
        g.chanBw = demod_.chanBw;
        g.taps = demod_.taps;
        g.decim = demod_.decim;
    }
    g.maxSamples = (int64_t)std::clamp(anMaxSamples_, 1e4, 256e6);
    if (g.s1 - g.s0 < 16) {
        why = "The region is too short. Select a longer region.";
        return false;
    }
    return true;
}

// The time range of the correlation template, or false.
bool App::analysisTemplate(double& t0, double& t1, std::string& why) const {
    if (anTmplSrc_ == 0) {
        if (!tMarkers_) {
            why = "Turn on the time markers (T) and put them around the signal to find.";
            return false;
        }
        t0 = std::min(tm1_, tm2_);
        t1 = std::max(tm1_, tm2_);
        return true;
    }
    if (anTmplBookmark_ < 0 || anTmplBookmark_ >= (int)bookmarks_.size()) {
        why = "Select the bookmark that has the signal to find.";
        return false;
    }
    t0 = bookmarks_[anTmplBookmark_].t0;
    t1 = bookmarks_[anTmplBookmark_].t1;
    return true;
}

// ---------------------------------------------------------------------------
// File sessions: the window's state as the "analysis" object
// ---------------------------------------------------------------------------
namespace {
const char* kRegionKeys[] = {"view", "markers", "bookmark", "segment"};

// The index of name in names (an enum's name function), or def.
template <class E>
int indexOf(const std::string& name, int count, const char* (*fn)(E), int def) {
    for (int i = 0; i < count; ++i)
        if (name == fn((E)i)) return i;
    return def;
}
}  // namespace

JsonValue App::analysisToJson() const {
    const AnaReq& r = anReq_;
    auto n = [](double v) { return jsonNumber(v); };
    auto b = [](bool v) { return std::string(v ? "true" : "false"); };
    auto q = [](const char* s) { return jsonQuote(s); };
    auto i = [](int v) { return std::to_string(v); };
    std::string j = "{\"open\": " + b(anOpen_) + ", \"tab\": " + q(anaKindName((AnaKind)anTab_)) +
                    ", \"region\": " + q(kRegionKeys[std::clamp(anRegion_, 0, 3)]) + ", \"bookmark\": " + i(anBookmark_) +
                    ", \"channel\": " + b(anUseChan_) + ", \"max_samples\": " + n(anMaxSamples_);
    j += ", \"measure\": {\"nfft\": " + i(r.measure.nfft) + ", \"window\": " + q(windowName((WindowType)r.measure.window)) + "}";
    j += ", \"spectrum\": {\"nfft\": " + i(r.spectrum.nfft) + ", \"window\": " + q(windowName((WindowType)r.spectrum.window)) +
         ", \"overlap\": " + n(r.spectrum.overlap) + ", \"max\": " + b(anSpecMax_) + ", \"min\": " + b(anSpecMin_) +
         ", \"density\": " + b(r.spectrum.density) + ", \"density_step\": " + n(r.spectrum.densityStepDb) + ", \"density_log\": " +
         b(densLog_) + "}";
    j += ", \"histogram\": {\"bins\": " + i(r.hist.bins) + ", \"show\": " + q(histQtyName((HistQty)anHistQty_)) +
         ", \"log\": " + b(anHistLog_) + "}";
    j += ", \"constellation\": {\"carrier\": " + q(carrierFixName((CarrierFix)r.cons.carrier)) + ", \"manual_hz\": " +
         n(r.cons.manualHz) + ", \"power\": " + i(r.cons.power) + ", \"normalize\": " + b(r.cons.normalize) +
         ", \"symbols\": " + b(anConsSymbols_) + ", \"density\": " + b(anConsDensity_) + "}";
    j += ", \"pulses\": {\"auto\": " + b(r.pulse.autoThreshold) + ", \"threshold_db\": " + n(r.pulse.thresholdDb) +
         ", \"hysteresis_db\": " + n(r.pulse.hysteresisDb) + ", \"min_width_s\": " + n(r.pulse.minWidthS) +
         ", \"smooth\": " + i(r.pulse.smooth) + "}";
    j += ", \"correlation\": {\"search\": " + b(r.corr.search) + ", \"template\": " + q(anTmplSrc_ ? "bookmark" : "markers") +
         ", \"template_bookmark\": " + i(anTmplBookmark_) + ", \"look_in\": " + q(anSearchView_ ? "view" : "segment") +
         ", \"threshold\": " + n(r.corr.threshold) + "}";
    j += ", \"symbols\": {\"detector\": " + q(symMethodName((SymMethod)r.sym.method)) + ", \"rate\": " + n(r.sym.rate) +
         ", \"min_rate\": " + n(r.sym.minRate) + ", \"max_rate\": " + n(r.sym.maxRate) + ", \"have_t0\": " +
         b(r.sym.haveT0) + ", \"t0_s\": " + n(r.sym.t0) + ", \"trace\": " + q(symTraceName((SymTrace)r.sym.trace)) +
         ", \"power\": " + i(r.sym.power) + ", \"viewer_cursors\": " + b(anViewerCursors_) + "}";
    j += ", \"cyclo\": {\"np\": " + i(r.cyclo.np) + ", \"blocks\": " + i(r.cyclo.maxP) + ", \"range_db\": " +
         n(anCycloRange_) + "}";
    j += ", \"demod\": {\"mode\": " + q(demodModeName((DemodMode)r.digital.mode)) + ", \"rate\": " + n(r.digital.rate) +
         ", \"auto\": " + b(r.digital.autoThreshold) + ", \"threshold\": " + n(r.digital.threshold) +
         ", \"differential\": " + b(r.digital.differential) + ", \"loop\": " + n(r.digital.loopGain) +
         ", \"error_plot\": " + i(anErrShow_) + ", \"view\": " + q(kBitViews[anBitsView_]) + ", \"hex\": " + b(anBitsView_ == 1) +
         ", \"invert\": " + b(anBitsInvert_) + ", \"lsb_first\": " + b(anBitsLsb_) + ", \"row_bits\": " + i(anRowBits_) +
         ", \"row_offset\": " + i(anRowOffset_) + ", \"pattern\": " + jsonQuote(anBitsPattern_) + ", \"rows_at_pattern\": " +
         b(anRowsAtPattern_) + ", \"file\": " + jsonQuote(anBitsPath_) + "}";
    j += ", \"detect\": {\"nfft\": " + i(r.detect.nfft) + ", \"window\": " + q(windowName((WindowType)r.detect.window)) +
         ", \"resolution_s\": " + n(r.detect.resolutionS) + ", \"auto\": " + b(r.detect.autoThreshold) +
         ", \"threshold_db\": " + n(r.detect.thresholdDb) + ", \"gap_s\": " + n(r.detect.gapS) + ", \"gap_hz\": " +
         n(r.detect.gapHz) + ", \"min_bw_hz\": " + n(r.detect.minBwHz) + ", \"min_duration_s\": " + n(r.detect.minDurS) +
         "}";
    j += ", \"phasenoise\": {\"per_decade\": " + i(r.phase.perDecade) + ", \"from_hz\": " + n(r.phase.intLo) + ", \"to_hz\": " +
         n(r.phase.intHi) + "}";
    const RangeDopplerParams& rp = r.rdop;
    j += ", \"rangedoppler\": {\"reference\": " + q(rdRefName((RdRef)rp.reference)) + ", \"ref_pulse\": " + i(rp.refPulse) +
         ", \"pulses\": " + i(rp.pulses) + ", \"pulse_db\": " + n(rp.pulseDb) + ", \"range_window\": " +
         q(windowName((WindowType)rp.rangeWindow)) + ", \"doppler_window\": " + q(windowName((WindowType)rp.dopplerWindow)) +
         ", \"remove_zero\": " + b(rp.removeZero) + ", \"delay_lo_s\": " + n(rp.delayLo) + ", \"delay_hi_s\": " +
         n(rp.delayHi) + ", \"range_db\": " + n(rp.rangeDb) + ", \"meters\": " + b(anRdMeters_) + "}}";
    JsonValue v;
    std::string err;
    if (!parseJson(j, v, err)) LOG_ERROR("analysis", "session state is not JSON: %s", err.c_str());
    return v;
}

void App::analysisFromJson(const JsonValue& v) {
    if (v.type != JsonValue::Type::Object) return;
    AnaReq& r = anReq_;
    const AnaReq def;
    auto num = [](const JsonValue* o, const char* k, double d, double lo, double hi) {
        const double x = o ? o->number(k, d) : d;
        return std::isfinite(x) ? std::clamp(x, lo, hi) : d;
    };
    auto pow2 = [&](const JsonValue* o, const char* k, int d, int lo, int hi) {
        return std::clamp(nextPow2((int64_t)num(o, k, d, lo, hi)), lo, hi);
    };
    auto win = [](const JsonValue* o, int d) {
        return o ? indexOf<WindowType>(o->string("window"), (int)WindowType::Count, windowName, d) : d;
    };
    anOpen_ = v.boolean("open");
    AnaKind k;
    anTab_ = anaKindFromName(v.string("tab"), k) ? (int)k : 0;
    anTabWant_ = anTab_;
    anRegion_ = 0;
    for (int i = 0; i < 4; ++i)
        if (v.string("region") == kRegionKeys[i]) anRegion_ = i;
    anBookmark_ = (int)num(&v, "bookmark", 0, 0, 1e6);
    anUseChan_ = v.boolean("channel", true);
    anMaxSamples_ = num(&v, "max_samples", 16e6, 1e4, 256e6);
    if (const JsonValue* o = v.get("measure")) {
        r.measure.nfft = pow2(o, "nfft", def.measure.nfft, 64, 1 << 20);
        r.measure.window = win(o, def.measure.window);
    }
    if (const JsonValue* o = v.get("spectrum")) {
        r.spectrum.nfft = pow2(o, "nfft", def.spectrum.nfft, 64, 1 << 20);
        r.spectrum.window = win(o, def.spectrum.window);
        r.spectrum.overlap = num(o, "overlap", def.spectrum.overlap, 0, 0.95);
        anSpecMax_ = o->boolean("max", true);
        anSpecMin_ = o->boolean("min", false);
        r.spectrum.density = o->boolean("density", false);
        r.spectrum.densityStepDb = num(o, "density_step", def.spectrum.densityStepDb, 0.1, 10);
        densLog_ = o->boolean("density_log", true);
    }
    if (const JsonValue* o = v.get("histogram")) {
        r.hist.bins = (int)num(o, "bins", def.hist.bins, 10, 4096);
        anHistQty_ = indexOf<HistQty>(o->string("show"), (int)HistQty::Count, histQtyName, 0);
        anHistLog_ = o->boolean("log");
    }
    if (const JsonValue* o = v.get("constellation")) {
        r.cons.carrier = indexOf<CarrierFix>(o->string("carrier"), (int)CarrierFix::Count, carrierFixName, def.cons.carrier);
        r.cons.manualHz = num(o, "manual_hz", 0, -1e12, 1e12);
        const int p = (int)num(o, "power", 4, 2, 8);
        r.cons.power = p == 2 || p == 8 ? p : 4;
        r.cons.normalize = o->boolean("normalize", true);
        anConsSymbols_ = o->boolean("symbols");
        anConsDensity_ = o->boolean("density", true);
    }
    if (const JsonValue* o = v.get("pulses")) {
        r.pulse.autoThreshold = o->boolean("auto", true);
        r.pulse.thresholdDb = num(o, "threshold_db", def.pulse.thresholdDb, -300, 300);
        r.pulse.hysteresisDb = num(o, "hysteresis_db", def.pulse.hysteresisDb, 0, 60);
        r.pulse.minWidthS = num(o, "min_width_s", 0, 0, 1e6);
        r.pulse.smooth = (int)num(o, "smooth", 1, 1, 65536);
    }
    if (const JsonValue* o = v.get("correlation")) {
        r.corr.search = o->boolean("search");
        anTmplSrc_ = o->string("template") == "bookmark" ? 1 : 0;
        anTmplBookmark_ = (int)num(o, "template_bookmark", 0, 0, 1e6);
        anSearchView_ = o->string("look_in") == "view";
        r.corr.threshold = num(o, "threshold", def.corr.threshold, 0.05, 1);
    }
    if (const JsonValue* o = v.get("symbols")) {
        r.sym.method = indexOf<SymMethod>(o->string("detector"), (int)SymMethod::Count, symMethodName, def.sym.method);
        r.sym.rate = num(o, "rate", 0, 0, 1e12);
        r.sym.minRate = num(o, "min_rate", 0, 0, 1e12);
        r.sym.maxRate = num(o, "max_rate", 0, 0, 1e12);
        r.sym.haveT0 = o->boolean("have_t0");
        r.sym.t0 = num(o, "t0_s", 0, -1e12, 1e12);
        r.sym.trace = indexOf<SymTrace>(o->string("trace"), (int)SymTrace::Count, symTraceName, def.sym.trace);
        const int p = (int)num(o, "power", 4, 2, 8);
        r.sym.power = p == 2 || p == 8 ? p : 4;
        anViewerCursors_ = o->boolean("viewer_cursors");
    }
    if (const JsonValue* o = v.get("cyclo")) {
        r.cyclo.np = pow2(o, "np", def.cyclo.np, 16, 256);
        r.cyclo.maxP = pow2(o, "blocks", def.cyclo.maxP, 16, 8192);
        anCycloRange_ = num(o, "range_db", 40, 5, 120);
    }
    if (const JsonValue* o = v.get("rangedoppler")) {
        RangeDopplerParams& rp = r.rdop;
        rp.reference = indexOf<RdRef>(o->string("reference"), (int)RdRef::Count, rdRefName, def.rdop.reference);
        rp.refPulse = (int)num(o, "ref_pulse", 0, 0, 4095);
        rp.pulses = (int)num(o, "pulses", def.rdop.pulses, 4, 4096);
        rp.pulseDb = num(o, "pulse_db", def.rdop.pulseDb, 0, 200);
        rp.rangeWindow = indexOf<WindowType>(o->string("range_window"), (int)WindowType::Count, windowName, def.rdop.rangeWindow);
        rp.dopplerWindow =
            indexOf<WindowType>(o->string("doppler_window"), (int)WindowType::Count, windowName, def.rdop.dopplerWindow);
        rp.removeZero = o->boolean("remove_zero");
        rp.delayLo = num(o, "delay_lo_s", 0, 0, 1e6);
        rp.delayHi = num(o, "delay_hi_s", 0, 0, 1e6);
        rp.rangeDb = num(o, "range_db", def.rdop.rangeDb, 3, 200);
        anRdMeters_ = o->boolean("meters");
    }
    if (const JsonValue* o = v.get("phasenoise")) {
        r.phase.perDecade = (int)num(o, "per_decade", def.phase.perDecade, 5, 100);
        r.phase.intLo = num(o, "from_hz", 0, 0, 1e12);
        r.phase.intHi = num(o, "to_hz", 0, 0, 1e12);
    }
    if (const JsonValue* o = v.get("demod")) {
        r.digital.mode = indexOf<DemodMode>(o->string("mode"), (int)DemodMode::Count, demodModeName, def.digital.mode);
        r.digital.rate = num(o, "rate", 0, 0, 1e12);
        r.digital.autoThreshold = o->boolean("auto", true);
        r.digital.threshold = num(o, "threshold", 0, -1e12, 1e12);
        r.digital.differential = o->boolean("differential");
        r.digital.loopGain = num(o, "loop", def.digital.loopGain, 0, 0.5);
        const std::string view = o->string("view");
        anBitsView_ = o->boolean("hex") ? 1 : 0;  // "hex": before issue #151
        for (int k = 0; k < 3; ++k)
            if (view == kBitViews[k]) anBitsView_ = k;
        anBitsInvert_ = o->boolean("invert");
        anBitsLsb_ = o->boolean("lsb_first");
        anRowBits_ = (int)num(o, "row_bits", 64, 1, kMaxRowBits);
        anRowOffset_ = (int)num(o, "row_offset", 0, -kMaxRowBits, 1e9);
        snprintf(anBitsPattern_, sizeof anBitsPattern_, "%s", o->string("pattern").c_str());
        anRowsAtPattern_ = o->boolean("rows_at_pattern");
        anErrShow_ = (int)num(o, "error_plot", 0, 0, 2);
        const std::string f = o->string("file");
        if (!f.empty()) snprintf(anBitsPath_, sizeof anBitsPath_, "%s", f.c_str());
    }
    if (const JsonValue* o = v.get("detect")) {
        r.detect.nfft = pow2(o, "nfft", def.detect.nfft, 64, 1 << 16);
        r.detect.window = win(o, def.detect.window);
        r.detect.resolutionS = num(o, "resolution_s", 0, 0, 1e6);
        r.detect.autoThreshold = o->boolean("auto", true);
        r.detect.thresholdDb = num(o, "threshold_db", def.detect.thresholdDb, -300, 300);
        r.detect.gapS = num(o, "gap_s", 0, 0, 1e6);
        r.detect.gapHz = num(o, "gap_hz", 0, 0, 1e12);
        r.detect.minBwHz = num(o, "min_bw_hz", 0, 0, 1e12);
        r.detect.minDurS = num(o, "min_duration_s", 0, 0, 1e6);
    }
}

// ---------------------------------------------------------------------------
// Textures for the density plots
// ---------------------------------------------------------------------------
void App::analysisTexture(int slot, const void* key, const std::vector<float>& v, int w, int h, bool logScale, float lo,
                          float hi) {
    AnTex& t = anTex_[slot];
    if (t.key == key && t.cmap == cmap_ && t.lo == lo && t.hi == hi && t.id) return;
    if (lutCmap_ != cmap_) buildLut();
    std::vector<uint32_t> px((size_t)w * h);
    float mx = 0;
    if (logScale)
        for (float x : v) mx = std::max(mx, x);
    const float lmx = std::log1p(std::max(mx, 1.f));
    for (size_t i = 0; i < px.size() && i < v.size(); ++i) {
        float f;
        if (logScale) f = v[i] > 0 ? 0.08f + 0.92f * std::log1p(v[i]) / lmx : 0.f;
        else f = (v[i] - lo) / std::max(1e-6f, hi - lo);
        const int k = std::clamp((int)(f * 255.f), 0, 255);
        px[i] = logScale && v[i] <= 0 ? IM_COL32(12, 12, 16, 255) : lut_[k];
    }
    win_.updateTexture(t.id, w, h, px.data());
    t.key = key;
    t.cmap = cmap_;
    t.lo = lo;
    t.hi = hi;
}

void App::drawDensity(AnTex& t, const void* key, const DensityImage& d) {
    if (d.cols <= 0 || d.levels <= 0 || !(d.peak > 0)) return;
    if (t.key != key || t.cmap != cmap_ || t.lo != (float)densLog_ || !t.id) {
        if (lutCmap_ != cmap_) buildLut();
        // The colors go up to the largest fraction. Logarithmic: over 4 decades (40 dB).
        // The top row of the texture is the highest level.
        std::vector<uint32_t> px((size_t)d.cols * (size_t)d.levels, 0);
        const float inv = 1 / d.peak;
        for (int k = 0; k < d.levels; ++k) {
            const float* src = &d.frac[(size_t)(d.levels - 1 - k) * (size_t)d.cols];
            uint32_t* dst = &px[(size_t)k * (size_t)d.cols];
            for (int c = 0; c < d.cols; ++c) {
                if (!(src[c] > 0)) continue;  // transparent
                const float f = densLog_ ? 1 + fastDb(src[c] * inv) / 40 : src[c] * inv;
                dst[c] = lut_[std::clamp((int)(f * 255.f), 12, 255)];
            }
        }
        win_.updateTexture(t.id, d.cols, d.levels, px.data());
        t.key = key;
        t.cmap = cmap_;
        t.lo = (float)densLog_;
    }
    ImPlot::PlotImage("##density", t.id, ImPlotPoint(d.f0, d.db0), ImPlotPoint(d.f1, d.db0 + d.levels * d.step));
    if (!ImPlot::IsPlotHovered()) return;
    const ImPlotPoint m = ImPlot::GetPlotMousePos();
    if (const float v = d.at(m.x, m.y); v > 0)
        ImGui::SetTooltip("%s, %.1f dBFS\n%.3g %% of the FFTs", fmtSI(m.x, "Hz", 8).c_str(), m.y, 100.0 * v);
}

// ---------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------
void App::drawAnalysisWindow() {
    pollAnalysis();
    if (!anOpen_ || liveMode_) return;
    const float fs = ImGui::GetFontSize();
    const ImGuiViewport* vp = ImGui::GetMainViewport();
    // At most the screen less the window's offset, so that nothing opens off the screen.
    ImGui::SetNextWindowSize(ImVec2(std::min(fs * 62, vp->WorkSize.x - fs * 5), std::min(fs * 42, vp->WorkSize.y - fs * 5)),
                             ImGuiCond_FirstUseEver);
    ImGui::SetNextWindowPos(ImVec2(vp->WorkPos.x + fs * 4, vp->WorkPos.y + fs * 4), ImGuiCond_FirstUseEver);
    if (!beginPane("Analysis###analysis", &anOpen_)) {
        ImGui::End();
        return;
    }
    snapClipToWindow();
    if (!file_) {
        ImGui::TextDisabled("Open a file first. The analysis tools work on the file viewer's data.");
        ImGui::End();
        snapClipReset();
        return;
    }

    // --- the input ---
    labelled("Region");
    ImGui::SetNextItemWidth(emW(15));
    ImGui::Combo("##anregion", &anRegion_, kRegionNames, IM_ARRAYSIZE(kRegionNames));
    ImGui::SetItemTooltip("The samples to analyze: the time range of the view, between the time markers,\n"
                          "of a bookmark, or the whole loaded segment.");
    if (anRegion_ == 2) {
        ImGui::SameLine();
        ImGui::SetNextItemWidth(emW(18));
        const char* bp = anBookmark_ >= 0 && anBookmark_ < (int)bookmarks_.size() ? bookmarks_[anBookmark_].name.c_str() : "(none)";
        if (ImGui::BeginCombo("##anbm", bp)) {
            for (int i = 0; i < (int)bookmarks_.size(); ++i)
                if (ImGui::Selectable(bookmarks_[i].name.c_str(), i == anBookmark_)) anBookmark_ = i;
            ImGui::EndCombo();
        }
    }
    ImGui::SameLine(0, fs);
    ImGui::Checkbox("Channel filter", &anUseChan_);
    ImGui::SetItemTooltip("On: analyze the output of the viewer's channel filter (when it is on).\n"
                          "Off: analyze the full band of the file.");
    ImGui::SameLine(0, fs);
    labelled("Max samples");
    InputSI("##anmax", &anMaxSamples_, "", emW(8), 4);
    ImGui::SetItemTooltip("The most samples that the histogram, constellation, correlation, symbol,\n"
                          "cyclostationary, demodulation and phase noise tabs hold in memory (8 bytes each).\n"
                          "The Identify tab uses at most 4 M of them.\n"
                          "The measurement, spectrum, pulse and detection tabs read the whole region in blocks.");

    AnaRegion reg;
    std::string why;
    const bool haveReg = analysisRegion(reg, why);
    {
        const ChannelReader rd(reg.src, reg.chanEnable, reg.chanOffset, reg.chanBw, reg.taps, reg.decim);
        const int64_t n = haveReg ? rd.outIndex(reg.s1) - rd.outIndex(reg.s0) : 0;
        ImGui::TextDisabled("%s to %s (%s), %s samples at %s%s", fmtSI(reg.s0 / fs_, "s", 7).c_str(),
                            fmtSI(reg.s1 / fs_, "s", 7).c_str(), fmtSI((reg.s1 - reg.s0) / fs_, "s", 4).c_str(),
                            fmtSI((double)n, "", 4).c_str(), fmtSI(rd.rate(), "S/s", 5).c_str(),
                            reg.chanEnable ? (", channel at " + fmtSI(rd.center(), "Hz", 7) + ", " +
                                              fmtSI(reg.chanBw, "Hz", 4) + " wide").c_str()
                                           : ", full band");
    }

    // --- the tabs ---
    int shown = -1;
    // Whole tab names, with scroll arrows when they do not fit: a shortened
    // name shows in full only under the mouse.
    if (ImGui::BeginTabBar("##antabs", ImGuiTabBarFlags_FittingPolicyScroll)) {
        for (int k = 0; k < kAnaKinds; ++k) {
            const ImGuiTabItemFlags fl = anTabWant_ == k ? ImGuiTabItemFlags_SetSelected : 0;
            if (ImGui::BeginTabItem(anaKindLabel((AnaKind)k), nullptr, fl)) {
                shown = k;
                ImGui::EndTabItem();
            }
        }
        ImGui::EndTabBar();
    }
    anTabWant_ = -1;
    if (shown < 0) {
        ImGui::End();
        snapClipReset();
        return;
    }
    anTab_ = shown;

    // --- the request for the open tab ---
    AnaReq req = anReq_;
    req.kind = (AnaKind)shown;
    req.reg = std::move(reg);
    bool ready = haveReg;
    if (req.kind == AnaKind::Spectrum) {
        req.spectrum.band = fMarkers_;
        req.spectrum.fLo = std::min(fm1_, fm2_);
        req.spectrum.fHi = std::max(fm1_, fm2_);
    }
    if (req.kind == AnaKind::Correlation && req.corr.search) {
        double a = 0, b = 0;
        ready = analysisTemplate(a, b, why);
        req.corr.tmplS0 = (int64_t)std::llround(a * fs_);
        req.corr.tmplS1 = (int64_t)std::llround(b * fs_);
        if (anSearchView_) {
            req.corr.searchS0 = std::clamp<int64_t>((int64_t)std::floor(tmin_ * fs_), segS0_, segS1_);
            req.corr.searchS1 = std::clamp<int64_t>((int64_t)std::ceil(tmax_ * fs_), segS0_, segS1_);
        } else {
            req.corr.searchS0 = segS0_;
            req.corr.searchS1 = segS1_;
        }
    }
    if (req.kind == AnaKind::RangeDoppler) {
        req.rdop.gaps = recordingGaps(annotations_);
        req.rdop.tmplS0 = req.rdop.tmplS1 = 0;
        if (req.rdop.reference == (int)RdRef::Template) {
            double a = 0, b = 0;
            ready = ready && analysisTemplate(a, b, why);
            req.rdop.tmplS0 = (int64_t)std::llround(a * fs_);
            req.rdop.tmplS1 = (int64_t)std::llround(b * fs_);
        }
    }
    if (req.kind == AnaKind::Constellation && anConsSymbols_) {
        const auto& sr = anRes_[(int)AnaKind::Symbols];
        if (sr && sr->sym.rate > 0) {
            req.cons.symbolRate = sr->sym.rate;
            req.cons.symbolT0 = sr->sym.t0;
        }
    }
    if (!(req.kind == AnaKind::Constellation && anConsSymbols_)) {
        req.cons.symbolRate = 0;
        req.cons.symbolT0 = 0;
    }
    req = anaOnlyKind(req);
    anStale_ = false;
    if (req.kind == AnaKind::Detect) {
        // A change of the settings of the tab ends the hold.
        const auto& cur = anRes_[shown];
        if (anDetHold_ && (!cur || !(cur->req.detect == req.detect))) anDetHold_ = false;
        anStale_ = anDetHold_ && cur && !(cur->req == req);
    } else if (req.kind == AnaKind::Demod) {
        const auto& cur = anRes_[shown];
        if (anDemHold_ && (!cur || !(cur->req.digital == req.digital))) anDemHold_ = false;
        anStale_ = anDemHold_ && cur && !(cur->req == req);
    }
    if (ready && !anStale_) {
        const auto& cur = anRes_[shown];
        if (!cur || !(cur->req == req)) anWorker_->submit(req);
    }

    // --- status ---
    const std::shared_ptr<AnaRes> res = anRes_[shown];
    if (!ready) {
        ImGui::TextColored(kColWarn, "%s", why.c_str());
    } else if (anWorker_->busy()) {
        const float p = anWorker_->progress();
        if (p >= 0) ImGui::TextDisabled("Calculating... %d %%", (int)(p * 100));
        else ImGui::TextDisabled("Calculating...");
    } else if (res && !res->err.empty()) {
        ImGui::TextColored(kColWarn, "%s", res->err.c_str());
    } else if (res) {
        const bool cut = res->used < res->wanted;
        ImGui::TextDisabled("%s samples in %.0f ms%s%s", fmtSI((double)res->used, "", 4).c_str(), res->seconds * 1e3,
                            res->gpu ? " (FFTs on the GPU)" : "",
                            !cut ? "" : req.kind == AnaKind::Identify && res->used >= kIdentSamples
                                ? "  (the first part of the region only)" : "  (the first part of the region only: see Max samples)");
    } else {
        ImGui::TextDisabled(" ");
    }
    ImGui::Separator();

    const bool fresh = res && res->err.empty() && ready;
    switch ((AnaKind)shown) {
        case AnaKind::Measure: drawAnMeasure(fresh ? res.get() : nullptr); break;
        case AnaKind::Spectrum: drawAnSpectrum(fresh ? res.get() : nullptr); break;
        case AnaKind::Histogram: drawAnHistogram(fresh ? res.get() : nullptr); break;
        case AnaKind::Constellation: drawAnConstellation(fresh ? res.get() : nullptr); break;
        case AnaKind::Pulses: drawAnPulses(fresh ? res.get() : nullptr); break;
        case AnaKind::Correlation: drawAnCorrelation(fresh ? res.get() : nullptr); break;
        case AnaKind::Symbols: drawAnSymbols(fresh ? res.get() : nullptr); break;
        case AnaKind::PhaseNoise: drawAnPhaseNoise(fresh ? res.get() : nullptr); break;
        case AnaKind::RangeDoppler: drawAnRangeDoppler(fresh ? res.get() : nullptr); break;
        case AnaKind::Identify: drawAnIdentify(fresh ? res.get() : nullptr); break;
        case AnaKind::Cyclo: drawAnCyclo(fresh ? res.get() : nullptr); break;
        case AnaKind::Demod: drawAnDemod(res && res->err.empty() && (ready || anStale_) ? res.get() : nullptr); break;
        case AnaKind::Detect: drawAnDetect(res && res->err.empty() && (ready || anStale_) ? res.get() : nullptr); break;
        default: break;
    }
    ImGui::End();
    snapClipReset();
}

// ---------------------------------------------------------------------------
// Measurements
// ---------------------------------------------------------------------------
void App::drawAnMeasure(const AnaRes* r) {
    MeasureParams& p = anReq_.measure;
    labelled("FFT size");
    nfftCombo("##anmnfft", p.nfft);
    ImGui::SameLine();
    labelled("Window");
    windowCombo("##anmwin", p.window);
    if (!r) return;
    const MeasureRes& m = r->measure;
    const float fs = ImGui::GetFontSize();
    if (ImGui::BeginTable("##anmtab", 2, ImGuiTableFlags_SizingFixedFit | ImGuiTableFlags_RowBg, ImVec2(fs * 22, 0))) {
        readout("Mean power", dbText(m.meanDb, "dBFS"));
        readout("Peak power", dbText(m.peakDb, "dBFS"));
        readout("PAPR", dbText(m.paprDb, "dB"), "Peak power over mean power (crest factor)");
        readout("Carrier", fmtSI(m.carrierHz, "Hz", 9), "The peak of the spectrum, interpolated");
        readout("Centroid", fmtSI(m.centroidHz, "Hz", 9), "The power-weighted mean frequency (over the noise floor)");
        readout("Occupied BW (99 %)", fmtSI(m.obwHz, "Hz", 5), "The band that has 99 % of the power");
        readout("  from", fmtSI(m.obwLo, "Hz", 9));
        readout("  to", fmtSI(m.obwHi, "Hz", 9));
        readout("-26 dB bandwidth", fmtSI(m.bw26Hz, "Hz", 5), "From the lowest to the highest bin 26 dB under the peak");
        readout("Noise floor", dbText(m.noiseDb, "dBFS/bin"), "The 20th percentile of the spectrum bins");
        readout("SNR", dbText(m.snrDb, "dB"), "In the occupied bandwidth, over the noise floor");
        readout("DC offset", numText(m.dcI, "I %.5f") + numText(m.dcQ, ", Q %.5f"));
        readout("DC power", dbText(m.dcDb, "dBc"), "The DC power over the total power");
        readout("I/Q gain imbalance", dbText(m.gainImbDb, "dB"), "The I power over the Q power, after the DC is removed");
        readout("I/Q phase imbalance", numText(m.phaseImbDeg, "%.3f degrees"), "The angle from 90 degrees between I and Q");
        readout("RBW", fmtSI(m.rbwHz, "Hz", 5));
        ImGui::EndTable();
    }
    ImGui::SameLine();
    if (ImPlot::BeginPlot("##anmplot", ImVec2(-1, -1), ImPlotFlags_NoLegend)) {
        // Fitted once for each result (issue #112): then it pans and zooms like
        // the viewer's spectrum. Double-click fits it again.
        double lo, hi;
        finiteRange(m.psdDb, 5, lo, hi);
        const ImPlotCond cond = anFitFor_[(int)AnaKind::Measure] != r ? ImPlotCond_Always : ImPlotCond_Once;
        anFitFor_[(int)AnaKind::Measure] = r;
        ImPlot::SetupAxes("Frequency", "dBFS");
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"Hz");
        if (!m.f.empty()) ImPlot::SetupAxesLimits(m.f.front(), m.f.back(), lo, hi, cond);
        setupSpacedTicksSI(ImAxis_X1, "Hz");
        ImPlot::SetNextLineStyle(kColA);
        ImPlot::PlotLine("Spectrum", m.f.data(), m.psdDb.data(), (int)m.f.size());
        // Shaded down to the lowest bin. Not -INFINITY: ImPlot makes that the
        // current axis minimum, which a fit then moves down on each frame (issue #112).
        ImPlot::SetNextFillStyle(kColC, 0.12f);
        ImPlot::PlotShaded("99 %", std::vector<double>{m.obwLo, m.obwHi}.data(),
                           std::vector<double>{m.noiseDb, m.noiseDb}.data(), 2, lo + 5);
        ImPlot::SetNextLineStyle(kColC);
        double nx[2] = {m.f.empty() ? 0 : m.f.front(), m.f.empty() ? 0 : m.f.back()}, ny[2] = {m.noiseDb, m.noiseDb};
        ImPlot::PlotLine("Noise floor", nx, ny, 2);
        double cx[1] = {m.carrierHz};
        ImPlot::SetNextLineStyle(kColB);
        ImPlot::PlotInfLines("Carrier", cx, 1);
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
}

// ---------------------------------------------------------------------------
// Spectrum
// ---------------------------------------------------------------------------
void App::drawAnSpectrum(const AnaRes* r) {
    SpectrumParams& p = anReq_.spectrum;
    labelled("FFT size");
    nfftCombo("##ansnfft", p.nfft);
    ImGui::SameLine();
    labelled("Window");
    windowCombo("##answin", p.window);
    ImGui::SameLine();
    labelled("Overlap");
    double ov = p.overlap * 100;
    if (InputSI("##ansov", &ov, "%", emW(6), 3)) p.overlap = std::clamp(ov, 0.0, 95.0) / 100;
    ImGui::SameLine();
    ImGui::Checkbox("Max", &anSpecMax_);
    ImGui::SameLine();
    ImGui::Checkbox("Min", &anSpecMin_);
    ImGui::SameLine();
    ImGui::Checkbox("Density", &p.density);
    ImGui::SetItemTooltip("Show how often each level occurs at each frequency (a persistence spectrum).\n"
                          "It shows short signals that the average hides. A smaller FFT size shows them better.");
    if (p.density) {
        ImGui::SameLine();
        labelled("Step");
        ImGui::SetNextItemWidth(emW(5));
        if (ImGui::InputDouble("##andstep", &p.densityStepDb, 0, 0, "%.3g dB")) p.densityStepDb = std::clamp(p.densityStepDb, 0.1, 10.0);
        ImGui::SetItemTooltip("The height of one density cell (0.1 to 10 dB)");
        ImGui::SameLine();
        ImGui::Checkbox("Log colors", &densLog_);
        ImGui::SetItemTooltip("On: rare signals show. Off: the color is in proportion to the time.");
    }
    if (!r) return;
    const SpectrumRes& s = r->spectrum;
    std::string line = "RBW " + fmtSI(s.rbwHz, "Hz", 4) + ", " + std::to_string(s.averages) + " averages, total " +
                       dbText(s.totalDb, "dBFS");
    if (r->req.spectrum.band)
        line += ".  Between the frequency markers: " + dbText(s.bandDb, "dBFS") + ", ACPR lower " +
                dbText(s.acprLoDb, "dBc") + ", upper " + dbText(s.acprHiDb, "dBc");
    else
        line += ".  Turn on the frequency markers (F) for the channel power and the ACPR.";
    ImGui::TextUnformatted(line.c_str());
    ImGui::SetItemTooltip("ACPR: the power in the bands of the same width below and above the band\n"
                          "between the frequency markers, relative to the power in that band.");
    if (ImPlot::BeginPlot("##ansplot", ImVec2(-1, -1))) {
        double lo, hi, l2, h2;
        finiteRange(s.avgDb, 5, lo, hi);
        if (anSpecMax_) {
            finiteRange(s.maxDb, 5, l2, h2);
            hi = std::max(hi, h2);
        }
        if (anSpecMin_) {
            finiteRange(s.minDb, 5, l2, h2);
            lo = std::max(std::min(lo, l2), hi - 200);  // an empty bin is -200 dB
        }
        if (p.density) lo -= 15;  // the single FFTs spread under the average
        const ImPlotCond cond = anFitFor_[(int)AnaKind::Spectrum] != r ? ImPlotCond_Always : ImPlotCond_Once;
        anFitFor_[(int)AnaKind::Spectrum] = r;
        ImPlot::SetupAxes("Frequency", "dBFS in one bin");
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"Hz");
        if (!s.f.empty()) ImPlot::SetupAxesLimits(s.f.front(), s.f.back(), lo, hi, cond);
        setupSpacedTicksSI(ImAxis_X1, "Hz");
        const int n = (int)s.f.size();
        if (p.density) drawDensity(anTex_[4], r, s.density);
        if (anSpecMax_) {
            ImPlot::SetNextLineStyle(kColB);
            ImPlot::PlotLine("Max hold", s.f.data(), s.maxDb.data(), n);
        }
        if (anSpecMin_) {
            ImPlot::SetNextLineStyle(kColC);
            ImPlot::PlotLine("Min hold", s.f.data(), s.minDb.data(), n);
        }
        ImPlot::SetNextLineStyle(kColA);
        ImPlot::PlotLine("Average", s.f.data(), s.avgDb.data(), n);
        if (r->req.spectrum.band) {
            const double lo = r->req.spectrum.fLo, hi = r->req.spectrum.fHi, w = hi - lo;
            double b[2] = {lo, hi};
            ImPlot::SetNextLineStyle(ImVec4(1.f, 0.6f, 0.9f, 1.f));
            ImPlot::PlotInfLines("Band", b, 2);
            double a[4] = {lo - w, lo, hi, hi + w};
            ImPlot::SetNextLineStyle(ImVec4(1.f, 0.6f, 0.9f, 0.35f));
            ImPlot::PlotInfLines("Adjacent", a, 4);
        }
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
}

// ---------------------------------------------------------------------------
// Histograms and CCDF
// ---------------------------------------------------------------------------
void App::drawAnHistogram(const AnaRes* r) {
    HistogramParams& p = anReq_.hist;
    labelled("Show");
    enumCombo<HistQty>("##anhq", anHistQty_, (int)HistQty::Count, histQtyName, 6);
    ImGui::SameLine();
    labelled("Bins");
    double b = p.bins;
    if (InputSI("##anhbins", &b, "", emW(6), 4)) p.bins = std::clamp((int)b, 10, 4096);
    ImGui::SameLine();
    ImGui::Checkbox("Log counts", &anHistLog_);
    if (!r) return;
    const HistogramRes& h = r->hist;
    const Histogram& g = h.h[anHistQty_];
    const char* units[] = {"FS", "FS", "FS", "Hz", "rad"};
    ImGui::Text("Mean %s, standard deviation %s.   CCDF: %.2f dB at 1 %%, %.2f dB at 0.1 %%, %.2f dB at 0.01 %%, peak %.2f dB",
                fmtSI(g.mean, units[anHistQty_], 5).c_str(), fmtSI(g.stdev, units[anHistQty_], 5).c_str(), h.papr1e2,
                h.papr1e3, h.papr1e4, h.peakDb);
    const float w = ImGui::GetContentRegionAvail().x;
    const float sp = ImGui::GetStyle().ItemSpacing.x;
    if (ImPlot::BeginPlot("##anhplot", ImVec2((w - sp) * 0.55f, -1), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes(histQtyName((HistQty)anHistQty_), "Count", ImPlotAxisFlags_AutoFit, ImPlotAxisFlags_AutoFit);
        if (anHistLog_) ImPlot::SetupAxisScale(ImAxis_Y1, ImPlotScale_Log10);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)units[anHistQty_]);
        setupSpacedTicksSI(ImAxis_X1, units[anHistQty_]);
        const int n = (int)g.counts.size();
        const double bw = (g.hi - g.lo) / std::max(1, n);
        std::vector<double> x(n), y(n);
        for (int i = 0; i < n; ++i) {
            x[i] = g.lo + (i + 0.5) * bw;
            y[i] = anHistLog_ ? std::max(0.5, g.counts[i]) : g.counts[i];
        }
        ImPlot::SetNextFillStyle(kColA, 0.8f);
        ImPlot::PlotBars("##h", x.data(), y.data(), n, bw);
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
    ImGui::SameLine();
    if (ImPlot::BeginPlot("CCDF of the power##anccdf", ImVec2(-1, -1), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("dB over the mean power", "Probability", ImPlotAxisFlags_AutoFit, 0);
        ImPlot::SetupAxisScale(ImAxis_Y1, ImPlotScale_Log10);
        ImPlot::SetupAxisLimits(ImAxis_Y1, 1e-6, 1, ImPlotCond_Always);
        std::vector<double> y = h.ccdfProb;
        for (double& v : y) v = std::max(v, 1e-7);
        ImPlot::SetNextLineStyle(kColA);
        ImPlot::PlotLine("Measured", h.ccdfDb.data(), y.data(), (int)y.size());
        // the CCDF of complex Gaussian noise, for reference
        std::vector<double> gx, gy;
        for (int i = 0; i <= 120; ++i) {
            const double x = i * 0.1;
            gx.push_back(x);
            gy.push_back(std::exp(-std::pow(10.0, x / 10)) / std::exp(-1.0));
        }
        ImPlot::SetNextLineStyle(ImVec4(0.7f, 0.7f, 0.7f, 0.6f));
        ImPlot::PlotLine("Gaussian noise", gx.data(), gy.data(), (int)gx.size());
        ImPlot::EndPlot();
    }
}

// ---------------------------------------------------------------------------
// Constellation
// ---------------------------------------------------------------------------
void App::drawAnConstellation(const AnaRes* r) {
    ConstellationParams& p = anReq_.cons;
    labelled("Carrier offset");
    enumCombo<CarrierFix>("##ancfix", p.carrier, (int)CarrierFix::Count, carrierFixName, 11);
    ImGui::SetItemTooltip("How to remove a carrier offset that is left after the channel filter:\n"
                          "None; Manual (type it); Mean frequency (FM, FSK, a tone);\n"
                          "x^N peak (M-PSK: also removes the mean phase).");
    if (p.carrier == (int)CarrierFix::Manual) {
        ImGui::SameLine();
        InputSI("##ancman", &p.manualHz, "Hz", emW(10));
    } else if (p.carrier == (int)CarrierFix::PowerN) {
        ImGui::SameLine();
        labelled("N");
        int pi = p.power == 2 ? 0 : p.power == 8 ? 2 : 1;
        ImGui::SetNextItemWidth(emW(5));
        if (ImGui::Combo("##ancpow", &pi, "2\0" "4\0" "8\0")) p.power = pi == 0 ? 2 : pi == 2 ? 8 : 4;
        ImGui::SetItemTooltip("2: BPSK, 4: QPSK and QAM, 8: 8-PSK");
    }
    ImGui::SameLine();
    ImGui::Checkbox("Normalize", &p.normalize);
    ImGui::SameLine();
    ImGui::Checkbox("Symbols only", &anConsSymbols_);
    {
        const auto& sr = anRes_[(int)AnaKind::Symbols];
        const bool have = sr && sr->sym.rate > 0;
        ImGui::SetItemTooltip(have ? "One point at each symbol center, with the rate and the timing of the Symbols tab."
                                   : "One point at each symbol center. Open the Symbols tab first: it finds the rate and the timing.");
    }
    ImGui::SameLine();
    ImGui::Checkbox("Density", &anConsDensity_);
    if (!r) return;
    const ConstellationRes& c = r->cons;
    ImGui::Text("Removed offset %s, RMS magnitude %.4f, magnitude deviation %.4f (%.1f %%)%s",
                fmtSI(c.removedHz, "Hz", 6).c_str(), c.rmsMag, c.magStdev, 100 * c.magStdev / std::max(1e-12, c.rmsMag),
                r->req.cons.symbolRate > 0 ? ", one point per symbol" : "");
    const float side = std::min(ImGui::GetContentRegionAvail().x, ImGui::GetContentRegionAvail().y);
    if (ImPlot::BeginPlot("##ancplot", ImVec2(side, side), ImPlotFlags_Equal | ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("I", "Q");
        ImPlot::SetupAxesLimits(-c.extent, c.extent, -c.extent, c.extent, ImPlotCond_Always);
        if (anConsDensity_ && c.bins > 0) {
            analysisTexture(0, &c, c.density, c.bins, c.bins, true, 0, 0);
            ImPlot::PlotImage("##dens", anTex_[0].id, ImPlotPoint(-c.extent, -c.extent), ImPlotPoint(c.extent, c.extent));
        } else {
            ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 1.5f, kColA, 0, kColA);
            ImPlot::PlotScatter("##pts", c.xs.data(), c.ys.data(), (int)c.xs.size());
        }
        double z[2] = {0, 0};
        ImPlot::SetNextLineStyle(ImVec4(1, 1, 1, 0.2f));
        ImPlot::PlotInfLines("##x0", z, 1);
        ImPlot::SetNextLineStyle(ImVec4(1, 1, 1, 0.2f));
        ImPlot::PlotInfLines("##y0", z, 1, ImPlotInfLinesFlags_Horizontal);
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
}

// ---------------------------------------------------------------------------
// Pulses
// ---------------------------------------------------------------------------
void App::drawAnPulses(const AnaRes* r) {
    PulseParams& p = anReq_.pulse;
    ImGui::Checkbox("Auto threshold", &p.autoThreshold);
    ImGui::SetItemTooltip("On: the threshold is the value below over the noise floor.\nOff: the threshold is the value below, in dBFS.");
    ImGui::SameLine();
    labelled(p.autoThreshold ? "Over the noise" : "Threshold");
    InputSI("##anpthr", &p.thresholdDb, "dB", emW(7), 4);
    ImGui::SameLine();
    labelled("Hysteresis");
    InputSI("##anphys", &p.hysteresisDb, "dB", emW(6), 3);
    ImGui::SameLine();
    labelled("Min width");
    InputSI("##anpmin", &p.minWidthS, "s", emW(8), 4);
    ImGui::SameLine();
    labelled("Smooth");
    double sm = p.smooth;
    if (InputSI("##anpsm", &sm, "", emW(5), 4)) p.smooth = std::clamp((int)sm, 1, 65536);
    ImGui::SetItemTooltip("Moving average of the power, in samples, before the threshold");
    if (!r) return;
    const PulseRes& pr = r->pulse;
    std::string groups;
    if (pr.priGroups.size() == 1) groups = "fixed PRI";
    else if (pr.priGroups.size() > 1 && pr.priGroups.size() <= 8) groups = std::to_string(pr.priGroups.size()) + " PRIs (stagger)";
    else if (pr.priGroups.size() > 8) groups = "varying PRI (jitter)";
    if (pr.pulses.empty()) {
        // Not "0 pulses ... mean PRI 0 s": zeros that read as a measurement.
        ImGui::Text("No pulses over the threshold (%s).", dbText(pr.thresholdDb, "dBFS").c_str());
        ImGui::TextDisabled("Lower %s, or select a region with pulses in it.",
                            p.autoThreshold ? "Over the noise" : "the threshold");
        return;
    }
    ImGui::Text("%zu pulses%s.  Noise %s, threshold %s.  Mean width %s, mean PRI %s (PRF %s), duty cycle %.3g %%%s%s",
                pr.pulses.size(), pr.truncated ? " (the first only)" : "", dbText(pr.noiseDb, "dBFS").c_str(),
                dbText(pr.thresholdDb, "dBFS").c_str(), fmtSI(pr.meanWidth, "s", 4).c_str(),
                fmtSI(pr.meanPri, "s", 5).c_str(), fmtSI(pr.meanPri > 0 ? 1 / pr.meanPri : 0, "Hz", 5).c_str(),
                100 * pr.dutyCycle, groups.empty() ? "" : ", ", groups.c_str());
    if (pr.priGroups.size() > 1 && pr.priGroups.size() <= 8) {
        std::string s = "PRIs:";
        for (double v : pr.priGroups) s += " " + fmtSI(v, "s", 5);
        ImGui::TextDisabled("%s", s.c_str());
    }
    ImGui::BeginDisabled(pr.pulses.empty());
    if (ImGui::Button("Add as bookmarks")) {
        const size_t n = std::min<size_t>(pr.pulses.size(), 1000);
        for (size_t i = 0; i < n; ++i) {
            const Pulse& u = pr.pulses[i];
            char name[64];
            snprintf(name, sizeof name, "Pulse %zu @ %s", i + 1, fmtSI(u.toa, "s", 6).c_str());
            bookmarks_.push_back({name, u.toa - 0.25 * u.width, u.toa + 1.25 * u.width});
        }
        status_ = "Added " + std::to_string(n) + " pulse bookmarks" + (pr.pulses.size() > n ? " (the first 1000)" : "");
    }
    ImGui::SetItemTooltip("A bookmark for each pulse (the first 1000), from a quarter width before it to a quarter width after it");
    ImGui::SameLine();
    if (ImGui::Button("Copy table")) ImGui::SetClipboardText(analysisReport(*r).c_str());
    ImGui::SetItemTooltip("All the pulses as CSV text");
    ImGui::EndDisabled();
    ImGui::SameLine();
    ImGui::TextDisabled("Click a pulse to show it in the viewer.");

    const float h = ImGui::GetContentRegionAvail().y;
    const float w = ImGui::GetContentRegionAvail().x;
    const float sp = ImGui::GetStyle().ItemSpacing.x;
    if (ImGui::BeginTable("##anptab", 9,
                          ImGuiTableFlags_ScrollX | ImGuiTableFlags_ScrollY | ImGuiTableFlags_RowBg | ImGuiTableFlags_BordersInnerV |
                              ImGuiTableFlags_SizingFixedFit | ImGuiTableFlags_Resizable,
                          ImVec2(w * 0.55f, h))) {
        ImGui::TableSetupScrollFreeze(1, 1);
        for (const char* c : {"#", "TOA", "Width", "PRI", "Peak", "Frequency", "Chirp", "Rise", "Fall"}) ImGui::TableSetupColumn(c);
        ImGui::TableHeadersRow();
        ImGuiListClipper clip;
        clip.Begin((int)pr.pulses.size());
        while (clip.Step()) {
            for (int i = clip.DisplayStart; i < clip.DisplayEnd; ++i) {
                const Pulse& u = pr.pulses[i];
                ImGui::TableNextRow();
                ImGui::TableNextColumn();
                char id[32];
                snprintf(id, sizeof id, "%d##p%d", i + 1, i);
                if (ImGui::Selectable(id, anPulseSel_ == i, ImGuiSelectableFlags_SpanAllColumns)) {
                    anPulseSel_ = i;
                    setView(u.toa - 0.5 * u.width, u.toa + 1.5 * u.width);
                }
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.toa, "s", 8).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.width, "s", 4).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(std::isfinite(u.pri) ? fmtSI(u.pri, "s", 5).c_str() : "-");
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(dbText(u.peakDb, "dBFS").c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.freqHz, "Hz", 8).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.chirpHzPerS, "Hz/s", 3).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(std::isfinite(u.rise) ? fmtSI(u.rise, "s", 3).c_str() : "-");
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(std::isfinite(u.fall) ? fmtSI(u.fall, "s", 3).c_str() : "-");
            }
        }
        ImGui::EndTable();
    }
    ImGui::SameLine();
    ImGui::BeginGroup();
    const float ph = (h - ImGui::GetStyle().ItemSpacing.y) * 0.5f;
    if (ImPlot::BeginPlot("Pulses aligned on the leading edge##anpov", ImVec2(w * 0.45f - sp, ph), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("Time from the TOA", "dBFS", ImPlotAxisFlags_AutoFit, ImPlotAxisFlags_AutoFit);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"s");
        setupSpacedTicksSI(ImAxis_X1, "s");
        const double floor = pr.noiseDb - 10;
        for (size_t i = 0; i < pr.overlayDb.size(); ++i) {
            const auto& row = pr.overlayDb[i];
            std::vector<double> y(row.size());
            for (size_t k = 0; k < row.size(); ++k) y[k] = std::max((double)row[k], floor);
            const bool sel = (int)i == anPulseSel_;
            ImPlot::SetNextLineStyle(sel ? kColB : ImVec4(kColA.x, kColA.y, kColA.z, 0.25f), sel ? 2.f : 1.f);
            char id[24];
            snprintf(id, sizeof id, "##o%zu", i);
            ImPlot::PlotLine(id, pr.overlayT.data(), y.data(), (int)y.size());
        }
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
    if (ImPlot::BeginPlot("PRI histogram##anpri", ImVec2(w * 0.45f - sp, ph), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("PRI", "Count", ImPlotAxisFlags_AutoFit, ImPlotAxisFlags_AutoFit);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"s");
        setupSpacedTicksSI(ImAxis_X1, "s");
        std::vector<double> pri;
        for (const Pulse& u : pr.pulses)
            if (std::isfinite(u.pri)) pri.push_back(u.pri);
        if (!pri.empty()) {
            ImPlot::SetNextFillStyle(kColA, 0.8f);
            ImPlot::PlotHistogram("##pri", pri.data(), (int)pri.size(), 100);
        }
        ImPlot::EndPlot();
    }
    ImGui::EndGroup();
}

// ---------------------------------------------------------------------------
// Correlation
// ---------------------------------------------------------------------------
void App::drawAnCorrelation(const AnaRes* r) {
    CorrelationParams& p = anReq_.corr;
    int mode = p.search ? 1 : 0;
    ImGui::RadioButton("Autocorrelation of the region", &mode, 0);
    ImGui::SetItemTooltip("Shows how the region repeats: frame lengths, preambles, the PRI, the OFDM cyclic prefix");
    ImGui::SameLine();
    ImGui::RadioButton("Find a template", &mode, 1);
    ImGui::SetItemTooltip("Finds each part of the file that looks like the template (normalized correlation)");
    p.search = mode == 1;
    if (p.search) {
        labelled("Template");
        ImGui::SetNextItemWidth(emW(14));
        ImGui::Combo("##antsrc", &anTmplSrc_, "Time markers\0Bookmark\0");
        if (anTmplSrc_ == 1) {
            ImGui::SameLine();
            ImGui::SetNextItemWidth(emW(18));
            const char* bp = anTmplBookmark_ >= 0 && anTmplBookmark_ < (int)bookmarks_.size()
                                 ? bookmarks_[anTmplBookmark_].name.c_str() : "(none)";
            if (ImGui::BeginCombo("##antbm", bp)) {
                for (int i = 0; i < (int)bookmarks_.size(); ++i)
                    if (ImGui::Selectable(bookmarks_[i].name.c_str(), i == anTmplBookmark_)) anTmplBookmark_ = i;
                ImGui::EndCombo();
            }
        }
        ImGui::SameLine();
        labelled("Look in");
        int sv = anSearchView_ ? 1 : 0;
        ImGui::SetNextItemWidth(emW(14));
        if (ImGui::Combo("##ansrange", &sv, "Whole segment\0View\0")) anSearchView_ = sv == 1;
        ImGui::SameLine();
        labelled("Threshold");
        InputSI("##ancthr", &p.threshold, "", emW(6), 3);
        p.threshold = std::clamp(p.threshold, 0.05, 1.0);
        ImGui::SetItemTooltip("The normalized correlation of a hit: 1 = the same as the template");
    }
    if (!r) return;
    const CorrelationRes& c = r->corr;
    if (!c.err.empty()) {
        ImGui::TextColored(kColWarn, "%s", c.err.c_str());
        return;
    }
    const float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetContentRegionAvail().y;
    if (c.search) {
        ImGui::Text("%zu hits%s for a template of %s", c.peaks.size(), c.truncated ? " (the first only)" : "",
                    fmtSI(c.tmplLen, "s", 4).c_str());
        ImGui::SameLine();
        ImGui::BeginDisabled(c.peaks.empty());
        if (ImGui::Button("Add as bookmarks##hits")) {
            const size_t n = std::min<size_t>(c.peaks.size(), 1000);
            for (size_t i = 0; i < n; ++i) {
                char name[64];
                snprintf(name, sizeof name, "Hit %zu @ %s", i + 1, fmtSI(c.peaks[i].x, "s", 6).c_str());
                bookmarks_.push_back({name, c.peaks[i].x, c.peaks[i].x + c.tmplLen});
            }
            status_ = "Added " + std::to_string(n) + " hit bookmarks";
        }
        ImGui::SameLine();
        if (ImGui::Button("Copy hits")) ImGui::SetClipboardText(analysisReport(*r).c_str());
        ImGui::EndDisabled();
    } else {
        std::string s = "Strongest lags:";
        for (size_t i = 0; i < std::min<size_t>(5, c.peaks.size()); ++i) {
            char b[80];
            snprintf(b, sizeof b, "  %s (%.3f)", fmtSI(c.peaks[i].x, "s", 5).c_str(), c.peaks[i].v);
            s += b;
        }
        if (c.peaks.empty()) s += " none";
        ImGui::TextUnformatted(s.c_str());
    }
    const float th = ImGui::GetContentRegionAvail().y;
    if (ImPlot::BeginPlot("##ancorr", ImVec2(w * (c.search ? 0.65f : 0.72f), th), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes(c.search ? "Time" : "Lag", c.search ? "Score" : "|R| / R(0)", ImPlotAxisFlags_AutoFit, 0);
        ImPlot::SetupAxisLimits(ImAxis_Y1, 0, 1.05, ImPlotCond_Always);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"s");
        setupSpacedTicksSI(ImAxis_X1, "s");
        ImPlot::SetNextLineStyle(kColA);
        ImPlot::PlotLine("##c", c.x.data(), c.y.data(), (int)c.x.size());
        if (c.search) {
            double t[1] = {r->req.corr.threshold};
            ImPlot::SetNextLineStyle(kColB);
            ImPlot::PlotInfLines("Threshold", t, 1, ImPlotInfLinesFlags_Horizontal);
        }
        std::vector<double> px, py;
        for (const CorrPeak& q : c.peaks) {
            px.push_back(q.x);
            py.push_back(q.v);
        }
        ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 3, kColB, 0, kColB);
        ImPlot::PlotScatter("Peaks", px.data(), py.data(), (int)px.size());
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
    ImGui::SameLine();
    if (ImGui::BeginTable("##ancpk", 2, ImGuiTableFlags_ScrollY | ImGuiTableFlags_RowBg | ImGuiTableFlags_SizingStretchProp,
                          ImVec2(-1, th))) {
        ImGui::TableSetupScrollFreeze(0, 1);
        ImGui::TableSetupColumn(c.search ? "Time" : "Lag");
        ImGui::TableSetupColumn(c.search ? "Score" : "|R|");
        ImGui::TableHeadersRow();
        ImGuiListClipper clip;
        clip.Begin((int)c.peaks.size());
        while (clip.Step())
            for (int i = clip.DisplayStart; i < clip.DisplayEnd; ++i) {
                ImGui::TableNextRow();
                ImGui::TableNextColumn();
                char id[64];
                snprintf(id, sizeof id, "%s##k%d", fmtSI(c.peaks[i].x, "s", 7).c_str(), i);
                if (ImGui::Selectable(id, false, ImGuiSelectableFlags_SpanAllColumns)) {
                    if (c.search) setView(c.peaks[i].x - 0.25 * c.tmplLen, c.peaks[i].x + 1.25 * c.tmplLen);
                    else ImGui::SetClipboardText(fmtSI(c.peaks[i].x, "s", 9).c_str());
                }
                ImGui::TableNextColumn();
                ImGui::Text("%.3f", c.peaks[i].v);
            }
        ImGui::EndTable();
    }
    (void)h;
}

// ---------------------------------------------------------------------------
// Symbols
// ---------------------------------------------------------------------------
void App::drawAnSymbols(const AnaRes* r) {
    SymbolParams& p = anReq_.sym;
    labelled("Detector");
    enumCombo<SymMethod>("##ansm", p.method, (int)SymMethod::Count, symMethodName, 12);
    ImGui::SetItemTooltip("What shows the symbol clock:\nEnvelope: shaped PSK and QAM\nEnvelope changes: OOK and ASK\n"
                          "Frequency changes: FSK, and PSK with sharp edges");
    ImGui::SameLine();
    labelled("Rate");
    optionalSI("##ansrate", p.rate, "Bd", 10, "estimate");
    ImGui::SetItemTooltip("Empty: use the estimate. Type a rate to set the cursors yourself.");
    ImGui::SameLine();
    labelled("Search");
    optionalSI("##ansmin", p.minRate, "Bd", 8, "auto");
    ImGui::SameLine();
    ImGui::TextUnformatted("to");
    ImGui::SameLine();
    optionalSI("##ansmax", p.maxRate, "Bd", 8, "auto");
    ImGui::SameLine();
    labelled("Trace");
    enumCombo<SymTrace>("##anstr", p.trace, (int)SymTrace::Count, symTraceName, 5);
    ImGui::SameLine();
    labelled("x^N");
    int pi = p.power == 2 ? 0 : p.power == 8 ? 2 : 1;
    ImGui::SetNextItemWidth(emW(5));
    if (ImGui::Combo("##anspow", &pi, "2\0" "4\0" "8\0")) p.power = pi == 0 ? 2 : pi == 2 ? 8 : 4;
    if (!r) return;
    const SymbolRes& s = r->sym;
    ImGui::Text("Estimate %s (line %.1f dB over the median)%s.  x^%d: peak at %s, carrier offset %s (%.1f dB)",
                fmtSI(s.estRate, "Bd", 7).c_str(), s.lineSnrDb, s.lineSnrDb < 6 ? ", weak: try another detector" : "",
                r->req.sym.power, fmtSI(s.powPeakHz, "Hz", 6).c_str(), fmtSI(s.powCarrierHz, "Hz", 6).c_str(), s.powPeakDb);
    if (p.haveT0) {
        ImGui::SameLine();
        if (ImGui::SmallButton("Use the estimated timing")) p.haveT0 = false;
    }
    ImGui::BeginDisabled(s.symV.empty());
    ImGui::Checkbox("Cursors in the viewer", &anViewerCursors_);
    ImGui::SetItemTooltip("Show the symbol cursors on the I/Q, AM, FM and PM plots of the viewer.\n"
                          "There, drag S0 to move the timing, and the second handle to change the rate.");
    ImGui::SameLine();
    if (ImGui::Button("Copy symbol values")) {
        std::string t;
        t.reserve(s.symV.size() * 10);
        char b[48];
        for (size_t i = 0; i < std::min<size_t>(s.symV.size(), 100000); ++i) {
            snprintf(b, sizeof b, "%s%.6g", i ? "," : "", s.symV[i]);
            t += b;
        }
        ImGui::SetClipboardText(t.c_str());
        status_ = "Copied " + std::to_string(std::min<size_t>(s.symV.size(), 100000)) + " symbol values";
    }
    ImGui::SetItemTooltip("The trace at each cursor (the first 100000), separated by commas");
    ImGui::SameLine();
    if (ImGui::Button("Use in Demodulation")) {
        anReq_.digital.rate = s.rate;
        anTabWant_ = (int)AnaKind::Demod;
    }
    ImGui::EndDisabled();
    ImGui::SameLine();
    ImGui::TextDisabled("%zu symbols at %s. Drag the red cursor to move the timing.", s.symV.size(), fmtSI(s.rate, "Bd", 7).c_str());

    const float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetContentRegionAvail().y;
    const float sp = ImGui::GetStyle().ItemSpacing.x, gy = ImGui::GetStyle().ItemSpacing.y;
    const float th = (h - gy) * 0.5f;
    // the trace and the cursors
    if (ImPlot::BeginPlot("##anstrace", ImVec2(w * 0.62f, th), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("Time from the region start", symTraceName((SymTrace)r->req.sym.trace), 0, ImPlotAxisFlags_AutoFit);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"s");
        setupSpacedTicksSI(ImAxis_X1, "s");
        const double T = s.rate > 0 ? 1 / s.rate : 0;
        if (T > 0) ImPlot::SetupAxisLimits(ImAxis_X1, 0, std::min<double>(40 * T, s.traceT.empty() ? 1 : s.traceT.back()), ImPlotCond_Once);
        ImPlot::SetupFinish();
        const ImPlotRect lim = ImPlot::GetPlotLimits();
        // only the samples in view, at most 20000 of them
        const double rate = r->rate;
        const int64_t n = (int64_t)s.traceY.size();
        const int64_t a = std::clamp<int64_t>((int64_t)std::floor(lim.X.Min * rate) - 1, 0, n);
        const int64_t b = std::clamp<int64_t>((int64_t)std::ceil(lim.X.Max * rate) + 2, a, n);
        const int64_t step = std::max<int64_t>(1, (b - a) / 20000);
        std::vector<double> x, y;
        for (int64_t k = a; k < b; k += step) {
            x.push_back(s.traceT[k]);
            y.push_back(s.traceY[k]);
        }
        ImPlot::SetNextLineStyle(kColA);
        ImPlot::PlotLine("##tr", x.data(), y.data(), (int)x.size());
        if (T > 0 && (lim.X.Max - lim.X.Min) / T < 2000) {
            std::vector<double> cx, cy;
            const double t0 = s.t0 - r->t0;
            const double first = t0 + std::ceil((lim.X.Min - t0) / T) * T;
            for (int k = 0; first + k * T <= lim.X.Max; ++k) cx.push_back(first + k * T);
            ImPlot::SetNextLineStyle(ImVec4(1, 1, 1, 0.18f));
            ImPlot::PlotInfLines("##cur", cx.data(), (int)cx.size());
            for (double t : cx) {
                const int64_t k = std::clamp<int64_t>((int64_t)std::llround(t * rate), 0, std::max<int64_t>(0, n - 1));
                cy.push_back(n ? s.traceY[k] : 0);
            }
            ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 3, kColB, 0, kColB);
            ImPlot::PlotScatter("##sym", cx.data(), cy.data(), (int)cx.size());
            // the first cursor in view moves the timing
            double drag = cx.empty() ? t0 : cx.front();
            if (ImPlot::DragLineX(1, &drag, kColCursor, 2)) {
                p.t0 = drag + r->t0;
                p.haveT0 = true;
                if (!(p.rate > 0)) p.rate = s.rate;
            }
        }
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
    ImGui::SameLine();
    if (ImPlot::BeginPlot("Eye##aneye", ImVec2(-1, th), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("Symbols", symTraceName((SymTrace)r->req.sym.trace), ImPlotAxisFlags_AutoFit, ImPlotAxisFlags_AutoFit);
        const double half = r->req.sym.eyeSymbols / 2.0;
        if (s.eyeW > 0) {
            analysisTexture(1, &s, s.eye, s.eyeW, s.eyeH, true, 0, 0);
            ImPlot::PlotImage("##eye", anTex_[1].id, ImPlotPoint(-half, s.eyeLo), ImPlotPoint(half, s.eyeHi));
        }
        ImPlot::EndPlot();
    }
    if (ImPlot::BeginPlot("Symbol clock line##anline", ImVec2(w * 0.5f - sp / 2, th), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("Rate", "dB", ImPlotAxisFlags_AutoFit, ImPlotAxisFlags_AutoFit);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"Bd");
        setupSpacedTicksSI(ImAxis_X1, "Bd");
        ImPlot::SetNextLineStyle(kColA);
        ImPlot::PlotLine("##l", s.lineF.data(), s.lineDb.data(), (int)s.lineF.size());
        double e[1] = {s.estRate};
        ImPlot::SetNextLineStyle(kColB);
        ImPlot::PlotInfLines("Estimate", e, 1);
        ImPlot::EndPlot();
    }
    ImGui::SameLine();
    char title[48];
    snprintf(title, sizeof title, "Spectrum of x^%d##anpow", r->req.sym.power);
    if (ImPlot::BeginPlot(title, ImVec2(-1, th), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("Frequency from the channel center", "dB", ImPlotAxisFlags_AutoFit, ImPlotAxisFlags_AutoFit);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"Hz");
        setupSpacedTicksSI(ImAxis_X1, "Hz");
        ImPlot::SetNextLineStyle(kColA);
        ImPlot::PlotLine("##p", s.powF.data(), s.powDb.data(), (int)s.powF.size());
        double e[1] = {s.powPeakHz};
        ImPlot::SetNextLineStyle(kColB);
        ImPlot::PlotInfLines("Peak", e, 1);
        ImPlot::EndPlot();
    }
}

// ---------------------------------------------------------------------------
// Symbol cursors on the viewer's time plots
// ---------------------------------------------------------------------------
bool App::symbolCursorsReady() const {
    const auto& r = anRes_[(int)AnaKind::Symbols];
    return r && r->err.empty() && (r->sym.rate > 0 || anReq_.sym.rate > 0);
}

void App::drawSymbolCursors() {
    if (!anViewerCursors_ || liveMode_ || !symbolCursorsReady()) return;
    const SymbolRes& s = anRes_[(int)AnaKind::Symbols]->sym;
    SymbolParams& p = anReq_.sym;
    // The settings first: a drag shows at once, before the tab calculates again.
    const double rate = p.rate > 0 ? p.rate : s.rate;
    const double t0 = p.haveT0 ? p.t0 : s.t0;
    if (!(rate > 0) || !std::isfinite(t0)) return;
    const ImPlotRect lim = ImPlot::GetPlotLimits();
    const SymbolCursors c = symbolCursors(rate, t0, lim.X.Min, lim.X.Max);
    if (c.xs.empty()) return;  // none in view, or too dense to show
    ImPlot::SetNextLineStyle(ImVec4(1.f, 1.f, 1.f, 0.22f));
    ImPlot::PlotInfLines("##symcur", c.xs.data(), (int)c.xs.size(), ImPlotItemFlags_NoFit);
    const ImVec4 colB(1.f, 0.6f, 0.2f, 0.8f);
    double a = c.s0, b = c.handle;
    const bool movedA = ImPlot::DragLineX(40, &a, kColCursor, 2.f);
    const bool movedB = ImPlot::DragLineX(41, &b, colB, 2.f);
    ImPlot::TagX(a, kColCursor, "S0");
    ImPlot::TagX(b, colB, "S%d", c.n);
    if (movedA && a != c.s0) {
        p.t0 = a;
        p.haveT0 = true;
        if (!(p.rate > 0)) p.rate = rate;
    } else if (movedB && b != c.handle) {
        if (const double r = rateFromHandle(c.s0, b, c.n); r > 0) {
            p.rate = r;
            p.t0 = c.s0;
            p.haveT0 = true;
        }
    }
}

// ---------------------------------------------------------------------------
// Cyclostationary
// ---------------------------------------------------------------------------
void App::drawAnCyclo(const AnaRes* r) {
    CycloParams& p = anReq_.cyclo;
    labelled("Channels");
    int ni = p.np == 32 ? 0 : p.np == 128 ? 2 : p.np == 256 ? 3 : 1;
    ImGui::SetNextItemWidth(emW(6));
    if (ImGui::Combo("##ancnp", &ni, "32\0" "64\0" "128\0" "256\0")) p.np = 32 << ni;
    ImGui::SetItemTooltip("The FFT size of the channelizer: the frequency resolution is the rate / this.\n"
                          "Large values are slower (the time goes up as its square).");
    ImGui::SameLine();
    labelled("Max blocks");
    int pi = 0;
    for (int v = 64; v < p.maxP; v *= 2) ++pi;
    ImGui::SetNextItemWidth(emW(7));
    if (ImGui::Combo("##ancp", &pi, "64\0" "128\0" "256\0" "512\0" "1024\0" "2048\0" "4096\0")) p.maxP = 64 << pi;
    ImGui::SetItemTooltip("The most channelizer blocks: the cycle frequency resolution is the rate / (blocks x channels / 4).");
    ImGui::SameLine();
    labelled("Range");
    InputSI("##ancrng", &anCycloRange_, "dB", emW(6), 3);
    anCycloRange_ = std::clamp(anCycloRange_, 5.0, 120.0);
    if (!r) return;
    const CycloRes& c = r->cyclo;
    std::string s = "Strongest cycle frequencies:";
    for (size_t i = 0; i < std::min<size_t>(5, c.peaks.size()); ++i) s += "  " + fmtSI(c.peaks[i].x, "Hz", 6) + numText(c.peaks[i].v, " (%.1f dB)");
    ImGui::TextUnformatted(s.c_str());
    ImGui::TextDisabled("%d channels, %d blocks of %d, %s samples. A symbol rate shows as a line at that cycle frequency.",
                        c.np, c.p, c.l, fmtSI((double)c.samples, "", 4).c_str());
    const float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetContentRegionAvail().y;
    const float gy = ImGui::GetStyle().ItemSpacing.y;
    if (ImPlot::BeginPlot("Spectral correlation##ancscd", ImVec2(w, (h - gy) * 0.6f), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("Cycle frequency (alpha)", "Frequency", 0, 0);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"Hz");
        ImPlot::SetupAxisFormat(ImAxis_Y1, formatValueSI, (void*)"Hz");
        ImPlot::SetupAxesLimits(c.aLo, c.aHi, c.fLo, c.fHi, ImPlotCond_Once);
        setupSpacedTicksSI(ImAxis_X1, "Hz");
        if (c.na > 0) {
            analysisTexture(2, &c, c.db, c.na, c.nf, false, (float)-anCycloRange_, 0.f);
            ImPlot::PlotImage("##scd", anTex_[2].id, ImPlotPoint(c.aLo, c.fLo), ImPlotPoint(c.aHi, c.fHi));
        }
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
    if (ImPlot::BeginPlot("Cyclic profile (the largest value at each alpha)##ancprof", ImVec2(w, -1), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("Cycle frequency (alpha)", "dB", 0, 0);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"Hz");
        ImPlot::SetupAxisLimits(ImAxis_X1, c.aLo, c.aHi, ImPlotCond_Once);
        ImPlot::SetupAxisLimits(ImAxis_Y1, -anCycloRange_, 3, ImPlotCond_Always);
        setupSpacedTicksSI(ImAxis_X1, "Hz");
        ImPlot::SetNextLineStyle(kColA);
        ImPlot::PlotLine("##prof", c.alpha.data(), c.profileDb.data(), (int)c.alpha.size());
        std::vector<double> px, py;
        for (const CorrPeak& q : c.peaks) {
            px.push_back(q.x);
            py.push_back(q.v);
        }
        ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 3, kColB, 0, kColB);
        ImPlot::PlotScatter("Peaks", px.data(), py.data(), (int)px.size());
        ImPlot::EndPlot();
    }
}

// ---------------------------------------------------------------------------
// Range-Doppler map (issue #152)
// ---------------------------------------------------------------------------
void App::drawAnRangeDoppler(const AnaRes* r) {
    RangeDopplerParams& p = anReq_.rdop;
    labelled("Reference");
    static const char* const refs[] = {"Mean of the pulses", "One pulse", "Template"};
    ImGui::SetNextItemWidth(emW(12));
    ImGui::Combo("##anrdref", &p.reference, refs, 3);
    ImGui::SetItemTooltip("The pulse of the matched filter:\n"
                          "Mean of the pulses: the pulses used, each turned to the phase of the first.\n"
                          "One pulse: the pulse in the box (0 is the first pulse used).\n"
                          "Template: the template of the Correlation tab (the time markers or a bookmark).");
    if (p.reference == (int)RdRef::Pulse) {
        ImGui::SameLine();
        ImGui::SetNextItemWidth(emW(7));
        ImGui::InputInt("##anrdrp", &p.refPulse);
        p.refPulse = std::clamp(p.refPulse, 0, 4095);
    }
    ImGui::SameLine();
    labelled("Pulses");
    ImGui::SetNextItemWidth(emW(7));
    ImGui::InputInt("##anrdn", &p.pulses, 0, 0);
    p.pulses = std::clamp(p.pulses, 4, 4096);
    ImGui::SetItemTooltip("The pulses of the coherent interval: the first of the region (4 to 4096).\n"
                          "More pulses give a finer Doppler resolution (the PRF divided by the pulses).");
    ImGui::SameLine();
    labelled("Pulses within");
    InputSI("##anrdpdb", &p.pulseDb, "dB", emW(6));
    p.pulseDb = std::clamp(p.pulseDb, 0.0, 200.0);
    ImGui::SetItemTooltip("The pulses used are those within this level of the strongest pulse: the direct pulses,\n"
                          "not the echoes. The pulse detection uses the settings of the Pulses tab.");
    labelled("Range window");
    windowCombo("##anrdrw", p.rangeWindow);
    ImGui::SetItemTooltip("On the reference: lower range sidelobes, and a wider peak");
    ImGui::SameLine();
    labelled("Doppler window");
    windowCombo("##anrddw", p.dopplerWindow);
    ImGui::SameLine();
    ImGui::Checkbox("Remove zero Doppler", &p.removeZero);
    ImGui::SetItemTooltip("Subtract the mean over the pulses at each delay: this removes the direct signal\n"
                          "and the echoes that do not move.");
    labelled("Delays");
    optionalSI("##anrdlo", p.delayLo, "s", 8, "0");
    ImGui::SameLine();
    ImGui::TextUnformatted("to");
    ImGui::SameLine();
    optionalSI("##anrdhi", p.delayHi, "s", 8, "PRI");
    ImGui::SetItemTooltip("The delays after each pulse. Empty: up to the PRI less the length of the reference.");
    ImGui::SameLine();
    labelled("Range");
    InputSI("##anrddb", &p.rangeDb, "dB", emW(6));
    p.rangeDb = std::clamp(p.rangeDb, 3.0, 200.0);
    ImGui::SetItemTooltip("The colors, and the points in the list: down to the strongest cell less this");
    ImGui::SameLine();
    ImGui::Checkbox("Meters and m/s", &anRdMeters_);
    ImGui::SetItemTooltip("Range = c delay / 2 and speed = c Doppler / (2 fc), for a monostatic radar.\n"
                          "A positive speed is toward the radar. fc is the center of the channel.");
    if (!r) return;
    const RangeDopplerRes& d = r->rdop;
    const bool m = anRdMeters_ && d.fc > 0;
    ImGui::Text("%d pulses, PRI %s (PRF %s), reference %s. Unambiguous: %s, +/- %s. Doppler resolution %s", d.pulses,
                fmtSI(d.pri, "s", 6).c_str(), fmtSI(d.prf, "Hz", 6).c_str(), fmtSI(d.refLen, "s", 4).c_str(),
                m ? fmtSI(d.rangeOf(d.pri), "m", 4).c_str() : fmtSI(d.pri, "s", 4).c_str(),
                m ? fmtSI(d.speedOf(d.prf / 2), "m/s", 4).c_str() : fmtSI(d.prf / 2, "Hz", 4).c_str(),
                fmtSI(d.prf / d.pulses, "Hz", 4).c_str());
    if (d.weaker > 0) {
        ImGui::SameLine();
        ImGui::TextDisabled("(%d weaker pulses not used)", d.weaker);
        ImGui::SetItemTooltip("The pulse detection found them, but they are more than Pulses within under the strongest\n"
                              "pulse: echoes, or a pulse train that changes its level.");
    }
    if (!d.warn.empty()) ImGui::TextColored(kColWarn, "%s", d.warn.c_str());
    // x: Doppler (or speed), y: delay (or range)
    const double xs = m ? d.speedOf(1) : 1, ys = m ? d.rangeOf(1) : 1;
    const double x0 = -d.prf / 2 * xs, x1 = d.prf / 2 * xs, y0 = d.delayLo * ys, y1 = d.delayHi * ys;
    const float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetContentRegionAvail().y;
    const float listW = std::min(w * 0.35f, ImGui::GetFontSize() * 24);
    const bool fit = anFitFor_[(int)AnaKind::RangeDoppler] != r;
    anFitFor_[(int)AnaKind::RangeDoppler] = r;
    if (fit) anRdSel_ = -1;
    if (ImPlot::BeginPlot("Range-Doppler##anrdp", ImVec2(w - listW - ImGui::GetStyle().ItemSpacing.x, h), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes(m ? "Speed (toward the radar)" : "Doppler", m ? "Range" : "Delay");
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)(m ? "m/s" : "Hz"));
        ImPlot::SetupAxisFormat(ImAxis_Y1, formatValueSI, (void*)(m ? "m" : "s"));
        ImPlot::SetupAxesLimits(x0, x1, y0, y1, fit ? ImPlotCond_Always : ImPlotCond_Once);
        setupSpacedTicksSI(ImAxis_X1, m ? "m/s" : "Hz");
        if (d.imgW > 0 && d.imgH > 0) {
            analysisTexture(6, r, d.img, d.imgW, d.imgH, false, (float)(d.peakDb - r->req.rdop.rangeDb), (float)d.peakDb);
            // the texture's first row is the shortest delay: at the bottom
            ImPlot::PlotImage("##rdmap", anTex_[6].id, ImPlotPoint(x0, y0), ImPlotPoint(x1, y1), ImVec2(0, 1), ImVec2(1, 0));
        }
        std::vector<double> px, py;
        for (const RdPoint& q : d.points) {
            px.push_back(q.dopplerHz * xs);
            py.push_back(q.delayS * ys);
        }
        ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 6, ImVec4(0, 0, 0, 0), 1.5f, kColC);
        ImPlot::PlotScatter("Points", px.data(), py.data(), (int)px.size());
        if (anRdSel_ >= 0 && anRdSel_ < (int)px.size()) {
            ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 10, ImVec4(0, 0, 0, 0), 2.5f, kColWarn);
            ImPlot::PlotScatter("Selected", &px[(size_t)anRdSel_], &py[(size_t)anRdSel_], 1);
        }
        if (ImPlot::IsPlotHovered() && d.imgW > 0 && d.imgH > 0) {
            const ImPlotPoint mp = ImPlot::GetPlotMousePos();
            const int c = (int)std::floor((mp.x - x0) / (x1 - x0) * d.imgW);
            const int k = (int)std::floor((mp.y - y0) / (y1 - y0) * d.imgH);
            if (c >= 0 && c < d.imgW && k >= 0 && k < d.imgH)
                ImGui::SetTooltip("%s, %s: %.1f dB", fmtSI(mp.x, m ? "m/s" : "Hz", 5).c_str(), fmtSI(mp.y, m ? "m" : "s", 5).c_str(),
                                  d.img[(size_t)k * (size_t)d.imgW + (size_t)c]);
        }
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
    ImGui::SameLine();
    ImGui::BeginChild("##anrdlist", ImVec2(listW, h));
    ImGui::Text("%zu points", d.points.size());
    ImGui::SetItemTooltip("The cells over their neighbors, 12 dB over the median cell and within the range of the\n"
                          "strongest, the strongest first. 0 dB is an echo of the size of the reference.");
    if (ImGui::BeginTable("##anrdpts", 3, ImGuiTableFlags_SizingFixedFit | ImGuiTableFlags_RowBg | ImGuiTableFlags_ScrollY)) {
        ImGui::TableSetupScrollFreeze(0, 1);
        ImGui::TableSetupColumn(m ? "Range" : "Delay");
        ImGui::TableSetupColumn(m ? "Speed" : "Doppler");
        ImGui::TableSetupColumn("Level");
        ImGui::TableHeadersRow();
        for (size_t i = 0; i < d.points.size(); ++i) {
            const RdPoint& q = d.points[i];
            ImGui::TableNextRow();
            ImGui::TableNextColumn();
            const std::string a = m ? fmtSI(q.rangeM, "m", 5) : fmtSI(q.delayS, "s", 5);
            if (ImGui::Selectable((a + "##rdp" + std::to_string(i)).c_str(), (int)i == anRdSel_,
                                  ImGuiSelectableFlags_SpanAllColumns))
                anRdSel_ = (int)i == anRdSel_ ? -1 : (int)i;
            ImGui::TableNextColumn();
            ImGui::TextUnformatted((m ? fmtSI(q.speedMps, "m/s", 5) : fmtSI(q.dopplerHz, "Hz", 5)).c_str());
            ImGui::TableNextColumn();
            ImGui::Text("%.1f dB", q.db);
        }
        ImGui::EndTable();
    }
    ImGui::EndChild();
}

// ---------------------------------------------------------------------------
// Phase noise (issue #150)
// ---------------------------------------------------------------------------
void App::drawAnPhaseNoise(const AnaRes* r) {
    PhaseNoiseParams& p = anReq_.phase;
    labelled("Points per decade");
    const int steps[] = {5, 10, 20, 50, 100};
    int at = 2;
    for (int i = 0; i < 5; ++i)
        if (p.perDecade >= steps[i]) at = i;
    ImGui::SetNextItemWidth(emW(5));
    if (ImGui::Combo("##anpnper", &at, "5\0" "10\0" "20\0" "50\0" "100\0")) p.perDecade = steps[at];
    ImGui::SetItemTooltip("Each point is the mean of the FFT bins around it. Fewer points give a smoother curve.");
    ImGui::SameLine();
    labelled("Integrate from");
    optionalSI("##anpnlo", p.intLo, "Hz", 8, "start");
    ImGui::SameLine();
    ImGui::TextUnformatted("to");
    ImGui::SameLine();
    optionalSI("##anpnhi", p.intHi, "Hz", 8, "end");
    ImGui::SetItemTooltip("The carrier offsets of the integrated phase error and of the jitter");
    if (!r) return;
    const PhaseNoiseRes& o = r->phase;
    if (!o.warn.empty()) ImGui::TextColored(kColWarn, "%s", o.warn.c_str());
    const float fs = ImGui::GetFontSize(), w = ImGui::GetContentRegionAvail().x, h = ImGui::GetContentRegionAvail().y;
    if (ImGui::BeginChild("##anpntabs", ImVec2(std::min(w * 0.4f, fs * 21), h))) {
        if (ImGui::BeginTable("##anpnr", 2, ImGuiTableFlags_SizingFixedFit | ImGuiTableFlags_RowBg)) {
            readout("Carrier", fmtSI(o.carrierHz, "Hz", 10), "The mean frequency in the region");
            readout("Drift", fmtSI(o.driftHzS, "Hz/s", 4), "The linear drift, which is removed");
            readout("Phase error", numText(o.rmsRad * 180 / M_PI, "%.4g deg RMS"),
                    "Integrated between the two offsets, with the spurs");
            readout("Jitter", std::isfinite(o.jitterS) ? fmtSI(o.jitterS, "s", 4) + " RMS" : "-",
                    "The phase error as a time, at the carrier frequency");
            readout("  from", fmtSI(o.intLo, "Hz", 4));
            readout("  to", fmtSI(o.intHi, "Hz", 4));
            for (const PhaseSpur& d : o.decades) readout(("L(" + fmtSI(d.f, "Hz", 3) + ")").c_str(), dbText(d.dbc, "dBc/Hz"));
            ImGui::EndTable();
        }
        ImGui::Text("%zu spurs", o.spurs.size());
        ImGui::SetItemTooltip("Lines in the spectrum of the phase. They are not in the curve.");
        if (!o.spurs.empty() && ImGui::BeginTable("##anpns", 2, ImGuiTableFlags_SizingFixedFit | ImGuiTableFlags_RowBg)) {
            ImGui::TableSetupColumn("Offset");
            ImGui::TableSetupColumn("Level");
            ImGui::TableHeadersRow();
            for (const PhaseSpur& d : o.spurs) readout(fmtSI(d.f, "Hz", 6).c_str(), dbText(d.dbc, "dBc"));
            ImGui::EndTable();
        }
    }
    ImGui::EndChild();
    ImGui::SameLine();
    if (ImPlot::BeginPlot("Phase noise##anpnp", ImVec2(-1, h))) {
        ImPlot::SetupAxes("Offset from the carrier", "dBc/Hz (spurs: dBc)");
        ImPlot::SetupAxisScale(ImAxis_X1, ImPlotScale_Log10);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"Hz");
        setupSpacedTicksSI(ImAxis_X1, "Hz");
        double lo = 1e9, hi = -1e9;
        for (double v : o.l) lo = std::min(lo, v), hi = std::max(hi, v);
        for (const PhaseSpur& d : o.spurs) lo = std::min(lo, d.dbc), hi = std::max(hi, d.dbc);
        if (lo > hi) lo = -100, hi = 0;
        const bool fit = anFitFor_[(int)AnaKind::PhaseNoise] != r;
        anFitFor_[(int)AnaKind::PhaseNoise] = r;
        const ImPlotCond cond = fit ? ImPlotCond_Always : ImPlotCond_Once;
        ImPlot::SetupAxisLimits(ImAxis_X1, o.fLo, o.fHi, cond);
        ImPlot::SetupAxisLimits(ImAxis_Y1, lo - 5, hi + 5, cond);
        ImPlot::SetNextLineStyle(kColA, 1.5f);
        ImPlot::PlotLine("L(f)", o.f.data(), o.l.data(), (int)o.f.size());
        std::vector<double> x, y;
        for (const PhaseSpur& d : o.spurs) {
            x.push_back(d.f);
            y.push_back(d.dbc);
        }
        if (!x.empty()) {
            ImPlot::SetNextLineStyle(kColB);
            ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 3, kColB, 0, kColB);
            ImPlot::PlotStems("Spurs (dBc)", x.data(), y.data(), (int)x.size(), lo - 5);
        }
        if (o.intLo > o.fLo || o.intHi < o.fHi) {
            const double lim[2] = {o.intLo, o.intHi};
            ImPlot::SetNextLineStyle(kColC);
            ImPlot::PlotInfLines("Integration", lim, 2);
        }
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
}

// ---------------------------------------------------------------------------
// Digital demodulation
// ---------------------------------------------------------------------------
void App::drawAnDemod(const AnaRes* r) {
    DigitalParams& p = anReq_.digital;
    labelled("Mode");
    enumCombo<DemodMode>("##andm", p.mode, (int)DemodMode::Count, demodModeName, 7);
    ImGui::SameLine();
    labelled("Rate");
    optionalSI("##andrate", p.rate, "Bd", 10, "estimate");
    ImGui::SameLine();
    if (p.mode == (int)DemodMode::OOK || p.mode == (int)DemodMode::FSK) {
        ImGui::Checkbox("Auto threshold", &p.autoThreshold);
        if (!p.autoThreshold) {
            ImGui::SameLine();
            InputSI("##andthr", &p.threshold, p.mode == (int)DemodMode::FSK ? "Hz" : "FS", emW(9));
        }
    } else {
        ImGui::Checkbox("Differential", &p.differential);
        ImGui::SetItemTooltip("A symbol is the phase change from the symbol before it.\n"
                              "This removes the phase ambiguity of the carrier recovery.");
    }
    ImGui::SameLine();
    labelled("Timing loop");
    InputSI("##andg", &p.loopGain, "", emW(6), 3);
    p.loopGain = std::clamp(p.loopGain, 0.0, 0.5);
    ImGui::SetItemTooltip("The gain of the Gardner timing loop. 0 = fixed timing from the estimate.");
    if (!r) return;
    const DigitalRes& d = r->digital;
    // The mode of the result, not of the control: after a change of the mode, the
    // old result stays until the new one is ready, and an FSK one has no Q values.
    const int mode = r->req.digital.mode;
    ImGui::Text("%zu symbols, %zu bits%s at %s%s", d.symT.size(), d.bits.size(), d.truncated ? " (the first only)" : "",
                fmtSI(d.rate, "Bd", 7).c_str(),
                mode >= (int)DemodMode::BPSK ? (", carrier offset " + fmtSI(d.carrierHz, "Hz", 6)).c_str()
                                             : (", threshold " + fmtSI(d.threshold, mode == (int)DemodMode::FSK ? "Hz" : "FS", 5)).c_str());
    // the bits as text, as hexadecimal or as a raster
    labelled("Bits as");
    ImGui::SetNextItemWidth(emW(9));
    static const char* const views[] = {"Text", "Hexadecimal", "Raster"};
    ImGui::Combo("##anbview", &anBitsView_, views, 3);
    ImGui::SameLine();
    ImGui::Checkbox("Invert", &anBitsInvert_);
    ImGui::SetItemTooltip("Show each 0 as 1 and each 1 as 0");
    if (anBitsView_ > 0) {
        ImGui::SameLine();
        ImGui::Checkbox("LSB first", &anBitsLsb_);
        ImGui::SetItemTooltip("The first bit of each byte is its least significant bit.\n"
                              "Raster: the bytes start at the start of each row.");
    }
    ImGui::SameLine();
    if (ImGui::Button("Copy bits")) {
        ImGui::SetClipboardText(anBitsText_.c_str());
        status_ = "Copied the bits";
    }
    ImGui::SameLine();
    labelled("File");
    ImGui::SetNextItemWidth(emW(30));
    ImGui::InputText("##anbitpath", anBitsPath_, sizeof anBitsPath_);
    ImGui::SetItemTooltip("A .txt file gets the bits as 0 and 1 characters; another file gets them packed\n"
                          "into bytes, the first bit in the most significant bit. wvt does not replace a file.\n"
                          "The file gets the bits as the demodulator gave them: Invert and LSB first do not change it.");
    ImGui::SameLine();
    if (ImGui::Button("Save bits")) {
        const std::string path = expandHome(anBitsPath_);
        anBitsMsgErr_ = true;
        if (path.empty()) {
            anBitsMsg_ = "Type a file name.";
        } else if (fileExists(path)) {
            anBitsMsg_ = "The file exists. Type a new name.";
        } else if (FILE* f = fopen(path.c_str(), "wbx")) {
            const bool txt = path.size() > 4 && path.compare(path.size() - 4, 4, ".txt") == 0;
            if (txt) {
                for (size_t i = 0; i < d.bits.size(); ++i) {
                    fputc('0' + d.bits[i], f);
                    if (i % 64 == 63) fputc('\n', f);
                }
                fputc('\n', f);
            } else {
                for (size_t i = 0; i < d.bits.size(); i += 8) {
                    uint8_t b = 0;
                    for (size_t k = 0; k < 8; ++k) b = (uint8_t)(b << 1 | (i + k < d.bits.size() ? d.bits[i + k] : 0));
                    fputc(b, f);
                }
            }
            const bool ok = fclose(f) == 0;
            anBitsMsgErr_ = !ok;
            anBitsMsg_ = ok ? "Wrote " + std::to_string(d.bits.size()) + " bits to " + path : "Could not write " + path;
            LOG_INFO("analysis", "%s", anBitsMsg_.c_str());
        } else {
            anBitsMsg_ = "Could not make " + path + ": " + errnoText(errno);
        }
    }
    if (!anBitsMsg_.empty()) {
        ImGui::SameLine();
        if (anBitsMsgErr_) ImGui::TextColored(kColWarn, "%s", anBitsMsg_.c_str());
        else ImGui::TextDisabled("%s", anBitsMsg_.c_str());
    }
    // The text for the text view and Copy bits (the raster copies the text).
    const int key = anBitsView_ | (int)anBitsInvert_ << 2 | (int)anBitsLsb_ << 3;
    if (anBitsFor_ != r || anBitsForKey_ != key) {
        anBitsFor_ = r;
        anBitsForKey_ = key;
        anBitsText_.clear();
        const size_t n = std::min<size_t>(d.bits.size(), 200000);
        const auto inv = (uint8_t)anBitsInvert_;
        if (anBitsView_ == 1) {
            static const char* hx = "0123456789abcdef";
            auto bit = [&](size_t i) {  // LSB first: the bits of each byte in the opposite order
                if (anBitsLsb_) i = i / 8 * 8 + 7 - i % 8;
                return i < n ? d.bits[i] ^ inv : 0;
            };
            for (size_t i = 0; i < n; i += 4) {
                int v = 0;
                for (size_t k = 0; k < 4; ++k) v = v << 1 | bit(i + k);
                anBitsText_ += hx[v];
                if (i % 256 == 252) anBitsText_ += '\n';
                else if (i % 32 == 28) anBitsText_ += ' ';
            }
        } else {
            for (size_t i = 0; i < n; ++i) {
                anBitsText_ += (char)('0' + (d.bits[i] ^ inv));
                if (i % 64 == 63) anBitsText_ += '\n';
                else if (i % 8 == 7) anBitsText_ += ' ';
            }
        }
    }
    if (anBitsView_ == 2) {
        // the raster's settings and the repeat lengths of the bits
        labelled("Bits per row");
        ImGui::SetNextItemWidth(emW(8));
        ImGui::InputInt("##anrowb", &anRowBits_, 1, 8);
        anRowBits_ = std::clamp(anRowBits_, 1, kMaxRowBits);
        ImGui::SameLine();
        labelled("Offset");
        ImGui::SetNextItemWidth(emW(8));
        ImGui::InputInt("##anrowo", &anRowOffset_, 1, 8);
        anRowOffset_ = std::clamp(anRowOffset_, -kMaxRowBits, (int)std::min<size_t>(d.bits.size(), INT_MAX));
        ImGui::SetItemTooltip("Moves the start of each row by this number of bits");
        ImGui::SameLine();
        ImGui::TextUnformatted("Repeats:");
        ImGui::SetItemTooltip("The row lengths at which the most bits are the same as the bit above them.\n"
                              "The percentage is the part of the bits that repeats. Click one to use it.");
        if (d.periods.empty()) {
            ImGui::SameLine();
            ImGui::TextDisabled("none found");
        }
        for (size_t k = 0; k < d.periods.size() && k < 6; ++k) {
            const BitPeriod& bp = d.periods[k];
            ImGui::SameLine();
            char lab[48];
            snprintf(lab, sizeof lab, "%d (%.0f %%)##rep%zu", bp.len, 100 * bp.score, k);
            if (ImGui::SmallButton(lab)) anRowBits_ = bp.len;
            ImGui::SetItemTooltip("Rows of %d bits: %.0f %% of the bits are the same as the bit %d before them", bp.len,
                                  100 * bp.score, bp.len);
        }
        labelled("Pattern");
        ImGui::SetNextItemWidth(emW(20));
        ImGui::InputTextWithHint("##anpat", "0110... or 0x2dd4", anBitsPattern_, sizeof anBitsPattern_);
        ImGui::SetItemTooltip("Highlights each occurrence of these bits in orange, for example a sync word.\n"
                              "Type 0 and 1, or hexadecimal digits after 0x. The bits are compared after Invert.");
        ImGui::SameLine();
        ImGui::Checkbox("Rows start at the pattern", &anRowsAtPattern_);
        ImGui::SetItemTooltip("Start a new row at each occurrence of the pattern, for frames that do not have the same length");
        if (anRaster_.res == r && anRaster_.badPattern) {
            ImGui::SameLine();
            ImGui::TextColored(kColWarn, "Type 0 and 1, or 0x and hexadecimal digits");
        } else if (anRaster_.res == r && !anRaster_.pattern.empty()) {
            ImGui::SameLine();
            ImGui::TextDisabled("%zu found", anRaster_.hits);
        }
    }
    const bool psk = mode >= (int)DemodMode::BPSK;
    const bool errs = psk && !d.error.evm.empty();
    if (errs) {
        const SymbolError& e = d.error;
        ImGui::Text("EVM %.2f %% RMS (%.1f dB), peak %.1f %% at %s.   Magnitude error %.2f %%, phase error %.2f deg RMS",
                    100 * e.evmRms, e.evmDb(), 100 * e.evmPeak, fmtSI(d.symT[e.peakAt], "s", 7).c_str(), 100 * e.magRms,
                    e.phRms * 180 / M_PI);
        ImGui::SetItemTooltip("The distance of each symbol from the nearest ideal point, relative to the size of the\n"
                              "ideal points. The MER is the same value in dB with a positive sign.");
        if (e.unsure) {
            ImGui::SameLine();
            ImGui::TextColored(kColWarn, "Many symbols can be wrong: the real EVM is higher");
        }
    }
    if (anStale_) {
        ImGui::TextColored(kColWarn, "This result is for the region and channel before you selected a symbol.");
        ImGui::SameLine();
        if (ImGui::SmallButton("Update")) anDemHold_ = false;
    }
    const float gy = ImGui::GetStyle().ItemSpacing.y;
    const float w = ImGui::GetContentRegionAvail().x, full = ImGui::GetContentRegionAvail().y;
    const float h = errs ? (full - gy) * 0.58f : full;
    // The snapshot of the tab: the plot at the right, and the raster at its left.
    auto snapRight = [&] {
        if (anBitsView_ != 2) {
            snapNotePlot(SnapPlot::Analysis);
            return;
        }
        ImVec2 a, b;
        plotFrame(a, b);
        snapNote(SnapPlot::Analysis, ImVec2(std::min(a.x, anRaster_.snapA.x), std::min(a.y, anRaster_.snapA.y)),
                 ImVec2(std::max(b.x, anRaster_.snapB.x), std::max(b.y, anRaster_.snapB.y)));
    };
    if (anBitsView_ == 2) drawBitRaster(*r, w * 0.5f, h);
    else
        ImGui::InputTextMultiline("##anbits", anBitsText_.data(), anBitsText_.size() + 1, ImVec2(w * 0.5f, h),
                                  ImGuiInputTextFlags_ReadOnly);
    ImGui::SameLine();
    if (psk) {
        const float side = std::min(ImGui::GetContentRegionAvail().x, h);
        if (ImPlot::BeginPlot("Symbols##andsym", ImVec2(side, side), ImPlotFlags_Equal | ImPlotFlags_NoLegend)) {
            ImPlot::SetupAxes("I", "Q", ImPlotAxisFlags_AutoFit, ImPlotAxisFlags_AutoFit);
            const size_t m = std::min<size_t>(d.soft.size(), 20000);
            ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 1.5f, kColA, 0, kColA);
            ImPlot::PlotScatter("##s", d.soft.data(), d.softQ.data(), (int)m);
            if (errs) {
                const double c = d.error.scale * (d.bitsPerSymbol == 2 ? M_SQRT1_2 : 1);
                const double ix[4] = {c, -c, c, -c}, iq[4] = {c, c, -c, -c}, bq[2] = {0, 0};
                ImPlot::SetNextMarkerStyle(ImPlotMarker_Plus, 7, kColB, 2, kColB);
                ImPlot::PlotScatter("Ideal", ix, d.bitsPerSymbol == 2 ? iq : bq, d.bitsPerSymbol == 2 ? 4 : 2);
            }
            if (anSymSel_ >= 0 && anSymSel_ < (int)d.softQ.size()) {
                ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 6, ImVec4(0, 0, 0, 0), 2, kColC);
                ImPlot::PlotScatter("Selected", &d.soft[(size_t)anSymSel_], &d.softQ[(size_t)anSymSel_], 1);
            }
            snapRight();
            ImPlot::EndPlot();
        }
    } else if (ImPlot::BeginPlot("Decision values##andsoft", ImVec2(-1, h), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes("Symbol", mode == (int)DemodMode::FSK ? "Hz from the threshold" : "Amplitude from the threshold",
                          0, ImPlotAxisFlags_AutoFit);
        ImPlot::SetupAxisLimits(ImAxis_X1, 0, std::min<double>(200, (double)d.soft.size()), ImPlotCond_Once);
        ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 2, kColA, 0, kColA);
        ImPlot::PlotLine("##soft", d.soft.data(), (int)d.soft.size());
        double z[1] = {0};
        ImPlot::SetNextLineStyle(kColB);
        ImPlot::PlotInfLines("Threshold", z, 1, ImPlotInfLinesFlags_Horizontal);
        if (anSymSel_ >= 0 && anSymSel_ < (int)d.soft.size()) {  // a bit clicked in the raster
            const double x = anSymSel_;
            ImPlot::SetNextLineStyle(kColC);
            ImPlot::PlotInfLines("Selected", &x, 1);
        }
        snapRight();
        ImPlot::EndPlot();
    }
    if (errs) drawSymbolError(*r, w, full - gy - h);
}

// The bits as an image, a row of anRowBits_ bits under the row before it (issue #151).
// The texture has only the rows in view, and no more rows and columns than the
// plot has pixels: a pixel for many bits shows their mean (gray).
void App::drawBitRaster(const AnaRes& r, float w, float h) {
    const DigitalRes& d = r.digital;
    BitRaster& R = anRaster_;
    if (R.res != &r || R.width != anRowBits_ || R.offset != anRowOffset_ || R.atPattern != anRowsAtPattern_ ||
        R.invert != anBitsInvert_ || R.pattern != anBitsPattern_) {
        std::vector<uint8_t> pat;
        R.badPattern = !parseBitPattern(anBitsPattern_, pat);
        std::vector<size_t> hits;
        if (!R.badPattern && !pat.empty()) hits = findBits(d.bits, pat, anBitsInvert_, d.bits.size());
        R.mark.assign(hits.empty() ? 0 : d.bits.size(), 0);
        for (size_t at : hits) std::fill_n(R.mark.begin() + (std::ptrdiff_t)at, pat.size(), uint8_t(1));
        R.hits = hits.size();
        const bool byPattern = anRowsAtPattern_ && !hits.empty();
        if (R.res != &r || R.width != anRowBits_ || R.atPattern != anRowsAtPattern_) R.fit = true;
        if (R.res != &r) R.selBit = -1;
        R.rows = bitRows(d.bits.size(), anRowBits_, anRowOffset_, byPattern ? &hits : nullptr);
        R.res = &r;
        R.width = anRowBits_;
        R.offset = anRowOffset_;
        R.atPattern = anRowsAtPattern_;
        R.invert = anBitsInvert_;
        R.pattern = anBitsPattern_;
        R.r0 = -1;  // make the texture again
    }
    const auto nrows = (int64_t)R.rows.size();
    const int W = R.width;
    // the bit in column c of row k, or -1
    auto bitAt = [&](int64_t k, int c) -> int64_t {
        if (k < 0 || k >= nrows || c < 0 || c >= W) return -1;
        if (anBitsLsb_) c = c / 8 * 8 + 7 - c % 8;
        const BitRow& row = R.rows[(size_t)k];
        const int64_t i = row.start + c;
        return i >= 0 && i < row.end ? i : -1;
    };
    if (!ImPlot::BeginPlot("Bits##anraster", ImVec2(w, h), ImPlotFlags_NoLegend)) return;
    ImPlot::SetupAxes("Bit in the row", "Row", 0, ImPlotAxisFlags_Invert);
    ImPlot::SetupAxisFormat(ImAxis_X1, "%.0f");
    ImPlot::SetupAxisFormat(ImAxis_Y1, "%.0f");
    ImPlot::SetupAxesLimits(0, W, 0, (double)std::max<int64_t>(nrows, 1), R.fit ? ImPlotCond_Always : ImPlotCond_Once);
    R.fit = false;
    const ImPlotRect lim = ImPlot::GetPlotLimits();
    const ImVec2 px = ImPlot::GetPlotSize();
    const int64_t r0 = std::clamp((int64_t)std::floor(lim.Y.Min), int64_t(0), nrows);
    const int64_t r1 = std::clamp((int64_t)std::ceil(lim.Y.Max), int64_t(0), nrows);
    if (r1 > r0) {
        const double colsInView = std::max(1.0, lim.X.Max - lim.X.Min);
        const int g = (int)std::max<int64_t>(1, (int64_t)std::ceil((double)(r1 - r0) / std::max(1.f, px.y)));
        const int gc = std::max(1, (int)std::floor(colsInView / std::max(1.f, px.x)));
        const int lsb = anBitsLsb_ ? 1 : 0;
        AnTex& t = anTex_[5];
        if (R.r0 != r0 || R.r1 != r1 || R.g != g || R.gc != gc || R.lsb != lsb || t.key != &r || !t.id) {
            const int tw = (W + gc - 1) / gc;
            const auto th = (int)((r1 - r0 + g - 1) / g);
            std::vector<uint32_t> pxl((size_t)tw * (size_t)th);
            const auto inv = (uint8_t)anBitsInvert_;
            for (int y = 0; y < th; ++y) {
                const int64_t ka = r0 + (int64_t)y * g, kb = std::min(r1, ka + g);
                for (int x = 0; x < tw; ++x) {
                    int ones = 0, cnt = 0, marked = 0;
                    for (int64_t k = ka; k < kb; ++k)
                        for (int c = x * gc; c < std::min(W, x * gc + gc); ++c) {
                            const int64_t i = bitAt(k, c);
                            if (i < 0) continue;
                            ++cnt;
                            ones += d.bits[(size_t)i] ^ inv;
                            if (!R.mark.empty()) marked += R.mark[(size_t)i];
                        }
                    uint32_t col;
                    if (cnt == 0) {
                        col = IM_COL32(64, 66, 74, 255);  // no bit
                    } else {
                        const float f = (float)ones / (float)cnt;
                        if (marked * 2 >= cnt) {  // the pattern: orange
                            col = IM_COL32((int)(110 + 145 * f), (int)(50 + 126 * f), (int)(64 * f), 255);
                        } else {
                            const int v = (int)(8 + 232 * f);
                            col = IM_COL32(v, v, v, 255);
                        }
                    }
                    pxl[(size_t)y * (size_t)tw + (size_t)x] = col;
                }
            }
            win_.updateTexture(t.id, tw, th, pxl.data());
            t.key = &r;
            R.r0 = r0;
            R.r1 = r1;
            R.g = g;
            R.gc = gc;
            R.lsb = lsb;
            R.tw = tw;
            R.th = th;
        }
        // The inverted y axis puts row r0 at the top: the texture's first row goes there.
        ImPlot::PlotImage("##raster", t.id, ImPlotPoint(0, (double)R.r0), ImPlotPoint((double)R.tw * R.gc, (double)(R.r0 + (int64_t)R.th * R.g)),
                          ImVec2(0, 1), ImVec2(1, 0));
    }
    // the selected bit
    if (R.selBit >= 0) {
        auto it = std::upper_bound(R.rows.begin(), R.rows.end(), R.selBit, [](int64_t b, const BitRow& row) { return b < row.start; });
        for (int pass = 0; pass < 2 && it != R.rows.begin(); ++pass) {  // with starts at a pattern, the row before can hold it
            --it;
            if (R.selBit >= std::max<int64_t>(it->start, 0) && R.selBit < it->end) {
                int c = (int)(R.selBit - it->start);
                if (anBitsLsb_) c = c / 8 * 8 + 7 - c % 8;
                const auto k = (double)(it - R.rows.begin());
                ImPlot::PushPlotClipRect();
                ImPlot::GetPlotDrawList()->AddRect(ImPlot::PlotToPixels(c, k), ImPlot::PlotToPixels(c + 1, k + 1),
                                                   ImGui::GetColorU32(kColC), 0, 0, 2);
                ImPlot::PopPlotClipRect();
                break;
            }
        }
    }
    if (ImPlot::IsPlotHovered()) {
        const ImPlotPoint m = ImPlot::GetPlotMousePos();
        const auto k = (int64_t)std::floor(m.y);
        const int c = (int)std::floor(m.x);
        const int64_t i = bitAt(k, c);
        if (i >= 0) {
            const int64_t sym = i / std::max(1, d.bitsPerSymbol) + d.firstBitSymbol;
            const bool haveT = sym >= 0 && sym < (int64_t)d.symT.size();
            ImGui::SetTooltip("Bit %lld: %d\nRow %lld, column %d%s%s", (long long)i, d.bits[(size_t)i] ^ (int)anBitsInvert_,
                              (long long)k, c, haveT ? "\nAt " : "", haveT ? fmtSI(d.symT[(size_t)sym], "s", 8).c_str() : "");
            // A click (not a drag, which moves the plot) shows the bit in the viewer.
            if (haveT && ImGui::IsMouseReleased(0) && ImGui::GetIO().MouseDragMaxDistanceSqr[0] < 16) {
                R.selBit = i;
                anSymSel_ = (int)sym;
                anDemHold_ = true;
                setView(d.symT[(size_t)sym] - 10 / d.rate, d.symT[(size_t)sym] + 10 / d.rate);
            }
        }
    }
    snapNotePlot(SnapPlot::Analysis);
    plotFrame(R.snapA, R.snapB);
    ImPlot::EndPlot();
}

// The error of each symbol over time (issue #149). A click shows the symbol in the viewer.
void App::drawSymbolError(const AnaRes& r, float w, float h) {
    const DigitalRes& d = r.digital;
    const SymbolError& e = d.error;
    static const char* const names[] = {"EVM", "Magnitude error", "Phase error"};
    const bool fit = anFitFor_[(int)AnaKind::Demod] != &r;
    anFitFor_[(int)AnaKind::Demod] = &r;
    if (fit) anSymSel_ = -1;  // a symbol of the result before
    auto select = [&](size_t k) {
        anSymSel_ = (int)k;
        anDemHold_ = true;
        setView(d.symT[k] - 10 / d.rate, d.symT[k] + 10 / d.rate);
    };
    ImGui::BeginGroup();
    labelled("Show");
    ImGui::SetNextItemWidth(emW(11));
    ImGui::Combo("##anderr", &anErrShow_, names, 3);
    ImGui::SameLine();
    if (ImGui::Button("Worst symbol")) select(e.peakAt);
    ImGui::SetItemTooltip("Select the symbol with the largest EVM and show it");
    if (anSymSel_ >= 0 && anSymSel_ < (int)e.evm.size()) {
        const auto k = (size_t)anSymSel_;
        ImGui::SameLine();
        ImGui::Text("Symbol %d at %s: EVM %.1f %%, magnitude %+.1f %%, phase %+.1f deg", anSymSel_, fmtSI(d.symT[k], "s", 8).c_str(),
                    100 * e.evm[k], 100 * e.mag[k], e.ph[k] * 180 / M_PI);
    }
    const std::vector<float>& v = anErrShow_ == 1 ? e.mag : anErrShow_ == 2 ? e.ph : e.evm;
    const double unit = anErrShow_ == 2 ? 180 / M_PI : 100;
    const float ph = std::max(ImGui::GetFontSize() * 6, h - ImGui::GetFrameHeightWithSpacing());
    if (ImPlot::BeginPlot("##anderrp", ImVec2(w, ph), ImPlotFlags_NoLegend)) {
        ImPlot::SetupAxes(nullptr, anErrShow_ == 2 ? "Degrees" : "%", 0, ImPlotAxisFlags_AutoFit | ImPlotAxisFlags_RangeFit);
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"s");
        ImPlot::SetupAxisLimits(ImAxis_X1, d.symT.front(), std::max(d.symT.back(), d.symT.front() + 1e-12), fit ? ImPlotCond_Always : ImPlotCond_Once);
        setupSpacedTicksSI(ImAxis_X1, "s");
        // The symbols in view. Few: a dot for each one. Many: the largest error in each of 2000 groups.
        const ImPlotRect lim = ImPlot::GetPlotLimits();
        const auto a = (size_t)(std::lower_bound(d.symT.begin(), d.symT.end(), lim.X.Min) - d.symT.begin());
        const auto b = (size_t)(std::upper_bound(d.symT.begin(), d.symT.end(), lim.X.Max) - d.symT.begin());
        const size_t n = b > a ? b - a : 0;
        std::vector<double> x, y;
        const size_t per = n <= 5000 ? 1 : n / 2000;
        for (size_t k = a; k < b; k += per) {
            size_t m = k;
            for (size_t i = k; i < std::min(b, k + per); ++i)
                if (std::abs(v[i]) > std::abs(v[m])) m = i;
            x.push_back(d.symT[m]);
            y.push_back(v[m] * unit);
        }
        if (per == 1) {
            ImPlot::SetNextMarkerStyle(ImPlotMarker_Circle, 1.5f, kColA, 0, kColA);
            ImPlot::PlotScatter("Symbols", x.data(), y.data(), (int)x.size());
        } else {
            ImPlot::SetNextLineStyle(kColA);
            ImPlot::PlotLine("Largest", x.data(), y.data(), (int)x.size());
        }
        // The trend: the RMS of groups of symbols (the mean for the signed errors).
        const size_t grp = std::max<size_t>(16, n / 400);
        x.clear();
        y.clear();
        for (size_t k = a; k + grp <= b; k += grp) {
            double s = 0;
            for (size_t i = k; i < k + grp; ++i) s += anErrShow_ == 0 ? (double)v[i] * v[i] : (double)v[i];
            s /= (double)grp;
            x.push_back(0.5 * (d.symT[k] + d.symT[k + grp - 1]));
            y.push_back((anErrShow_ == 0 ? std::sqrt(s) : s) * unit);
        }
        ImPlot::SetNextLineStyle(kColB, 2);
        ImPlot::PlotLine("Trend", x.data(), y.data(), (int)x.size());
        if (anSymSel_ >= 0 && anSymSel_ < (int)v.size()) {
            ImPlot::SetNextLineStyle(kColC);
            ImPlot::PlotInfLines("Selected", &d.symT[(size_t)anSymSel_], 1);
        }
        // A click (not a drag, which moves the plot) selects the nearest symbol and shows it.
        if (n > 0 && ImPlot::IsPlotHovered() && ImGui::IsMouseReleased(0) &&
            ImGui::GetIO().MouseDragMaxDistanceSqr[0] < 16) {
            const double t = ImPlot::GetPlotMousePos().x;
            auto i = (size_t)(std::lower_bound(d.symT.begin(), d.symT.end(), t) - d.symT.begin());
            i = std::min(i, d.symT.size() - 1);
            if (i > 0 && t - d.symT[i - 1] < d.symT[i] - t) --i;
            // In a group, the one that is drawn.
            if (per > 1)
                for (size_t k = i > per ? i - per : 0, e1 = std::min(d.symT.size(), i + per); k < e1; ++k)
                    if (std::abs(v[k]) > std::abs(v[i])) i = k;
            select(i);
        }
        ImPlot::EndPlot();
    }
    ImGui::EndGroup();
}

// ---------------------------------------------------------------------------
// Identification: a best guess of what the signal is
// ---------------------------------------------------------------------------
void App::drawAnIdentify(const AnaRes* r) {
    ImGui::TextWrapped("A best guess for one signal. Put the region and the channel filter on it, or select it on the Detection tab.");
    if (!r) return;
    const IdentRes& d = r->ident;
    const IdentFeatures& f = d.feat;
    const float fs = ImGui::GetFontSize();
    for (const std::string& t : d.notes) {
        ImGui::PushStyleColor(ImGuiCol_Text, kColWarn);
        ImGui::TextWrapped("%s", t.c_str());
        ImGui::PopStyleColor();
    }
    const float w = ImGui::GetContentRegionAvail().x, h = ImGui::GetContentRegionAvail().y;
    const int nf = (int)d.forms.size(), nm = (int)d.matches.size();
    anIdentSel_ = std::clamp(anIdentSel_, 0, std::max(0, nf + nm - 1));
    if (ImGui::BeginChild("##anidl", ImVec2(w * 0.55f, h))) {
        // One list of guesses: a click on one shows why. `first`: its place in both lists.
        auto list = [&](const char* id, const char* head, int first, int n, auto text, auto level) {
            if (!ImGui::BeginTable(id, 2, ImGuiTableFlags_RowBg | ImGuiTableFlags_BordersInnerV)) return;
            ImGui::TableSetupColumn(head, ImGuiTableColumnFlags_WidthStretch);
            ImGui::TableSetupColumn("Confidence", ImGuiTableColumnFlags_WidthFixed, emW(12));
            ImGui::TableHeadersRow();
            for (int i = 0; i < n; ++i) {
                ImGui::TableNextRow();
                ImGui::TableNextColumn();
                ImGui::PushID(first + i);
                if (ImGui::Selectable("##anids", anIdentSel_ == first + i, ImGuiSelectableFlags_SpanAllColumns)) anIdentSel_ = first + i;
                ImGui::PopID();
                ImGui::SameLine(0, 0);
                ImGui::TextUnformatted(text(i).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(identLevelName(level(i)));
            }
            ImGui::EndTable();
        };
        if (nf) {
            list("##anidf", "Form of the signal", 0, nf, [&](int i) { return d.forms[i].text; }, [&](int i) { return d.forms[i].level; });
        } else {
            ImGui::TextUnformatted("Unknown: no form fits the signal.");
        }
        ImGui::Spacing();
        if (nm) {
            list("##anidm", "Known signals that fit", nf, nm,
                 [&](int i) { return d.matches[i].name + " (" + d.matches[i].where + ")"; }, [&](int i) { return d.matches[i].level; });
        } else {
            ImGui::TextDisabled("No known signal fits the form, the bandwidth and the frequency.");
        }
        if (nf + nm) {
            ImGui::SeparatorText("Why");
            const auto& why = anIdentSel_ < nf ? d.forms[anIdentSel_].why : d.matches[anIdentSel_ - nf].why;
            for (const std::string& t : why) {
                ImGui::Bullet();
                ImGui::TextWrapped("%s", t.c_str());
            }
        }
        if (ImGui::Button("Copy##anidc")) ImGui::SetClipboardText(analysisReport(*r).c_str());
        ImGui::SetItemTooltip("The guesses, the reasons and the measured values as text");
    }
    ImGui::EndChild();
    ImGui::SameLine();
    if (ImGui::BeginChild("##anidr", ImVec2(0, h))) {
        if (ImGui::BeginTable("##anidt", 2, ImGuiTableFlags_SizingFixedFit | ImGuiTableFlags_RowBg)) {
            readout("Center", fmtSI(f.centerHz, "Hz", 9));
            readout("Bandwidth", fmtSI(f.bwHz, "Hz", 4), "99 % of the power, without the noise");
            readout("SNR", dbText(f.snrDb, "dB"), "In this bandwidth");
            readout("Envelope kurtosis", numText(f.envKurt, "%.2f"), "1 = constant, 2 = like noise. The noise is removed.");
            readout("Strongest line", numText(100 * f.carrierFrac, "%.1f %%"), "Its part of the power");
            const IdentForm top = d.forms.empty() ? IdentForm::Count : d.forms[0].form;
            const bool data = top >= IdentForm::OOK && top <= IdentForm::QAM;
            if (std::isfinite(f.rate) && (data || top == IdentForm::Count)) {
                readout("Symbol rate", fmtSI(f.rate, "Bd", 6), "The strongest clock. A line that is not far over the median can be chance.");
                readout("Clock line", dbText(f.rateLineDb, "dB"), "Over the median of the range");
            }
            if (f.fskLevels) readout("Frequency levels", std::to_string(f.fskLevels) + ", " + fmtSI(f.fskSpacingHz, "Hz", 4) + " apart");
            if (f.bursts) {
                readout("Bursts", std::to_string(f.bursts));
                readout("Burst width", fmtSI(f.widthS, "s", 4), "The median");
                if (std::isfinite(f.priS)) readout("Burst to burst", fmtSI(f.priS, "s", 4), "The median of the time from start to start");
                readout("Time on", numText(100 * f.duty, "%.3g %%"));
            }
            ImGui::EndTable();
        }
        if (ImPlot::BeginPlot("##anidp", ImVec2(-1, std::max(ImGui::GetContentRegionAvail().y, fs * 10)), ImPlotFlags_NoLegend)) {
            const ImPlotCond cond = anFitFor_[(int)AnaKind::Identify] != r ? ImPlotCond_Always : ImPlotCond_Once;
            anFitFor_[(int)AnaKind::Identify] = r;
            ImPlot::SetupAxes("Frequency", "dBFS/bin");
            ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"Hz");
            setupSpacedTicksSI(ImAxis_X1, "Hz");
            double lo = 0, hi = 0;
            finiteRange(d.psdDb, 5, lo, hi);
            if (!d.f.empty()) ImPlot::SetupAxisLimits(ImAxis_X1, d.f.front(), d.f.back(), cond);
            ImPlot::SetupAxisLimits(ImAxis_Y1, lo, hi, cond);
            ImPlot::SetNextLineStyle(kColA);
            ImPlot::PlotLine("Spectrum", d.f.data(), d.psdDb.data(), (int)d.f.size());
            const double band[2] = {f.centerHz - f.bwHz / 2, f.centerHz + f.bwHz / 2};
            ImPlot::SetNextLineStyle(kColC);
            ImPlot::PlotInfLines("Bandwidth", band, 2);
            snapNotePlot(SnapPlot::Analysis);
            ImPlot::EndPlot();
        }
    }
    ImGui::EndChild();
}

// ---------------------------------------------------------------------------
// Signal detection
// ---------------------------------------------------------------------------
void App::saveDetectAnnotations(const AnaRes& r) {
    const std::string meta = r.req.reg.src.file ? sigmfMetaPath(r.req.reg.src.file->path()) : std::string();
    if (meta.empty()) return;
    int removed = 0;
    std::string err;
    const auto add = detectAnnotations(r.detect.sig, r.req.reg.src.fs);
    if (!sigmfReplaceAnnotations(meta, kDetectGenerator, add, removed, err)) {
        LOG_ERROR("analysis", "%s", err.c_str());
        status_ = "Annotations not saved: " + err;
        return;
    }
    LOG_INFO("analysis", "%zu signals saved as annotations in %s (%d replaced)", add.size(), meta.c_str(), removed);
    status_ = "Saved " + std::to_string(add.size()) + " signals as annotations in " + meta +
              (removed ? " (replaced " + std::to_string(removed) + ")" : "");
    // Show them: read the file back, as when it is opened.
    if (file_ && sigmfMetaPath(file_->path()) == meta) setAnnotations(guessMeta(meta).annotations);
    showAnnotations_ = true;
}

void App::drawAnDetect(const AnaRes* r) {
    DetectParams& p = anReq_.detect;
    labelled("FFT size");
    int nf = p.nfft;
    if (nfftCombo("##andnfft", nf)) p.nfft = std::min(nf, 1 << 16);
    ImGui::SetItemTooltip("The frequency resolution is the rate / this (up to 65536)");
    ImGui::SameLine();
    labelled("Window");
    windowCombo("##andwin", p.window);
    ImGui::SameLine();
    labelled("Time resolution");
    optionalSI("##andres", p.resolutionS, "s", 9, "auto");
    ImGui::SetItemTooltip("The time of one row of the spectrogram. Empty: the region in up to 2048 rows,\n"
                          "with at least 4 FFTs in each row when the region is long enough");
    ImGui::Checkbox("Auto threshold##andauto", &p.autoThreshold);
    ImGui::SetItemTooltip("On: the threshold is the value at the right over the noise floor.\n"
                          "Off: the threshold is the value at the right, in dBFS in one bin.");
    ImGui::SameLine();
    labelled(p.autoThreshold ? "Over the noise" : "Threshold");
    InputSI("##andthr", &p.thresholdDb, "dB", emW(7), 4);
    ImGui::SameLine();
    labelled("Join gaps");
    optionalSI("##andgt", p.gapS, "s", 8, "2 rows");
    ImGui::SameLine();
    optionalSI("##andgf", p.gapHz, "Hz", 8, "3 bins");
    ImGui::SetItemTooltip("Parts of a signal that are this close in time and in frequency are one signal");
    ImGui::SameLine();
    labelled("Min BW");
    optionalSI("##andmbw", p.minBwHz, "Hz", 8, "none");
    ImGui::SameLine();
    labelled("Min duration");
    optionalSI("##andmdur", p.minDurS, "s", 8, "none");
    if (!r) return;
    const DetectRes& d = r->detect;
    ImGui::Text("%zu signals%s.  Noise %s, threshold %s.  Rows of %s (%d FFTs), RBW %s", d.sig.size(),
                d.truncated ? " (the first only)" : "", dbText(d.noiseDb, "dBFS/bin").c_str(),
                dbText(d.thresholdDb, "dBFS/bin").c_str(), fmtSI(d.rowS, "s", 4).c_str(), d.fftsPerRow,
                fmtSI(d.rbwHz, "Hz", 4).c_str());
    if (anStale_) {
        ImGui::TextColored(kColWarn, "This list is for the region and channel before you selected a signal.");
        ImGui::SameLine();
        if (ImGui::SmallButton("Update")) anDetHold_ = false;
    }
    const bool haveSel = anDetSel_ >= 0 && anDetSel_ < (int)d.sig.size();
    auto select = [&](int i) {
        anDetSel_ = i;
        anDetHold_ = true;
        const Detection& u = d.sig[i];
        const double m = std::max(0.1 * u.duration(), d.rowS);
        setView(u.t0 - m, u.t1 + m);
    };
    auto tune = [&](int i) {
        const Detection& u = d.sig[i];
        anDetHold_ = true;
        const AnaRegion g = detectRegion(r->req.reg, d, u, AnaKind::Detect, segS0_, segS1_);
        setChannel(g.chanOffset, g.chanBw);
        status_ = "Channel set to " + fmtSI(u.fCenter, "Hz", 9) + ", " + fmtSI(g.chanBw, "Hz", 4) + " wide";
    };
    // Another tab on the signal alone: its time goes to the time markers (so
    // it shows in the viewer, and can be changed there), its band to the channel.
    auto analyzeWith = [&](int i, AnaKind k) {
        const AnaRegion g = detectRegion(r->req.reg, d, d.sig[i], k, segS0_, segS1_);
        select(i);
        tune(i);
        setChannel(g.chanOffset, g.chanBw);  // wider for the identification
        tMarkers_ = true;
        tm1_ = (double)g.s0 / fs_;
        tm2_ = (double)g.s1 / fs_;
        anRegion_ = 1;
        anUseChan_ = true;
        anTabWant_ = (int)k;
        status_ = std::string(anaKindLabel(k)) + " of signal " + std::to_string(i + 1) + ": the time markers and the channel are on it";
    };
    ImGui::BeginDisabled(!haveSel);
    if (ImGui::Button("Tune channel")) tune(anDetSel_);
    ImGui::SetItemTooltip("Set the viewer's channel filter to the selected signal (its bandwidth + 20 %%).\n"
                          "The other tabs then analyze that signal alone. Double-click a row to do the same.");
    ImGui::SameLine();
    labelled("Analyze");
    for (const AnaKind k : {AnaKind::Identify, AnaKind::Pulses, AnaKind::Symbols, AnaKind::Demod}) {
        if (k != AnaKind::Identify) ImGui::SameLine();
        if (ImGui::Button((std::string(anaKindLabel(k)) + "##anto").c_str())) analyzeWith(anDetSel_, k);
        ImGui::SetItemTooltip("Analyze the selected signal alone on this tab: puts the time markers on its time\n"
                              "and the channel filter on its band. The list stays on the Detection tab.");
    }
    ImGui::EndDisabled();
    ImGui::SameLine();
    ImGui::BeginDisabled(d.sig.empty());
    if (ImGui::Button("Add as bookmarks##andbm")) {
        const size_t n = std::min<size_t>(d.sig.size(), 1000);
        for (size_t i = 0; i < n; ++i) {
            const Detection& u = d.sig[i];
            char name[80];
            snprintf(name, sizeof name, "Signal %zu @ %s", i + 1, fmtSI(u.fCenter, "Hz", 7).c_str());
            bookmarks_.push_back({name, u.t0, u.t1});
        }
        status_ = "Added " + std::to_string(n) + " signal bookmarks" + (d.sig.size() > n ? " (the first 1000)" : "");
    }
    ImGui::SetItemTooltip("A bookmark for the time of each signal (the first 1000)");
    ImGui::SameLine();
    if (ImGui::Button("Copy table##andcp")) ImGui::SetClipboardText(analysisReport(*r).c_str());
    ImGui::SetItemTooltip("All the signals as CSV text");
    ImGui::SameLine();
    const std::string meta = r->req.reg.src.file ? sigmfMetaPath(r->req.reg.src.file->path()) : std::string();
    ImGui::BeginDisabled(meta.empty());
    if (ImGui::Button("Save as annotations##andan")) ImGui::OpenPopup("Save as annotations?##andanq");
    ImGui::EndDisabled();
    ImGui::SetItemTooltip(meta.empty() ? "Only for a SigMF recording (.sigmf-meta)"
                                       : "Write the signals into the recording's .sigmf-meta as SigMF annotations.\n"
                                         "The viewer shows them, also when you open the recording again.");
    ImGui::EndDisabled();
    if (ImGui::BeginPopupModal("Save as annotations?##andanq", nullptr, ImGuiWindowFlags_AlwaysAutoResize)) {
        ImGui::Text("Write %zu signals as annotations into", d.sig.size());
        ImGui::TextUnformatted(meta.c_str());
        ImGui::TextDisabled("The signals that wvt saved there before are replaced. Other annotations stay.");
        if (ImGui::Button("Save")) {
            saveDetectAnnotations(*r);
            ImGui::CloseCurrentPopup();
        }
        ImGui::SameLine();
        if (ImGui::Button("Cancel") || ImGui::IsKeyPressed(ImGuiKey_Escape)) ImGui::CloseCurrentPopup();
        ImGui::EndPopup();
    }
    ImGui::SameLine();
    ImGui::TextDisabled("Click a signal to show it.");

    const float h = ImGui::GetContentRegionAvail().y;
    const float w = ImGui::GetContentRegionAvail().x;
    const float sp = ImGui::GetStyle().ItemSpacing.x;
    if (ImGui::BeginTable("##andtab", 7,
                          ImGuiTableFlags_ScrollX | ImGuiTableFlags_ScrollY | ImGuiTableFlags_RowBg | ImGuiTableFlags_BordersInnerV |
                              ImGuiTableFlags_SizingFixedFit | ImGuiTableFlags_Resizable,
                          ImVec2(w * 0.45f, h))) {
        ImGui::TableSetupScrollFreeze(1, 1);
        for (const char* c : {"#", "Start", "Duration", "Center", "Bandwidth", "Power", "SNR"}) ImGui::TableSetupColumn(c);
        ImGui::TableHeadersRow();
        ImGuiListClipper clip;
        clip.Begin((int)d.sig.size());
        while (clip.Step()) {
            for (int i = clip.DisplayStart; i < clip.DisplayEnd; ++i) {
                const Detection& u = d.sig[i];
                ImGui::TableNextRow();
                ImGui::TableNextColumn();
                char id[32];
                snprintf(id, sizeof id, "%d##d%d", i + 1, i);
                if (ImGui::Selectable(id, anDetSel_ == i,
                                      ImGuiSelectableFlags_SpanAllColumns | ImGuiSelectableFlags_AllowDoubleClick)) {
                    select(i);
                    if (ImGui::IsMouseDoubleClicked(ImGuiMouseButton_Left)) tune(i);
                }
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.t0, "s", 7).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.duration(), "s", 4).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.fCenter, "Hz", 8).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(fmtSI(u.bw(), "Hz", 4).c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(dbText(u.powerDb, "dBFS").c_str());
                ImGui::TableNextColumn();
                ImGui::TextUnformatted(dbText(u.snrDb, "dB").c_str());
            }
        }
        ImGui::EndTable();
    }
    ImGui::SameLine();
    if (ImPlot::BeginPlot("##andplot", ImVec2(w * 0.55f - sp, h), ImPlotFlags_NoLegend)) {
        const ImPlotCond cond = anFitFor_[(int)AnaKind::Detect] != r ? ImPlotCond_Always : ImPlotCond_Once;
        anFitFor_[(int)AnaKind::Detect] = r;
        ImPlot::SetupAxes("Time", "Frequency");
        ImPlot::SetupAxisFormat(ImAxis_X1, formatValueSI, (void*)"s");
        ImPlot::SetupAxisFormat(ImAxis_Y1, formatValueSI, (void*)"Hz");
        ImPlot::SetupAxesLimits(d.tLo, d.tHi, d.fLo, d.fHi, cond);
        setupSpacedTicksSI(ImAxis_X1, "s");
        if (d.imgW > 0) {
            analysisTexture(3, &d, d.img, d.imgW, d.imgH, false, d.dispLo, d.dispHi);
            ImPlot::PlotImage("##dimg", anTex_[3].id, ImPlotPoint(d.tLo, d.fLo), ImPlotPoint(d.tHi, d.fHi));
        }
        if (r->req.reg.chanEnable) {
            const double band[2] = {d.searchLo, d.searchHi};
            ImPlot::SetNextLineStyle(ImVec4(1, 1, 1, 0.35f));
            ImPlot::PlotInfLines("Searched band", band, 2, ImPlotInfLinesFlags_Horizontal);
        }
        // The boxes of the signals (up to 5000), and a click on one selects it.
        ImDrawList* dl = ImPlot::GetPlotDrawList();
        ImPlot::PushPlotClipRect();
        const size_t nb = std::min<size_t>(d.sig.size(), 5000);
        for (size_t i = 0; i < nb; ++i) {
            const Detection& u = d.sig[i];
            const ImVec2 a = ImPlot::PlotToPixels(u.t0, u.fHi), b = ImPlot::PlotToPixels(u.t1, u.fLo);
            const bool sel = (int)i == anDetSel_;
            dl->AddRect(ImVec2(std::min(a.x, b.x - 2), a.y), ImVec2(std::max(b.x, a.x + 2), std::max(b.y, a.y + 2)),
                        ImGui::GetColorU32(sel ? kColCursor : ImVec4(1, 1, 1, 0.8f)), 0, 0, sel ? 2.5f : 1.f);
        }
        ImPlot::PopPlotClipRect();
        if (ImPlot::IsPlotHovered() && ImGui::IsMouseReleased(ImGuiMouseButton_Left) &&
            ImGui::GetMouseDragDelta(ImGuiMouseButton_Left).x == 0 && ImGui::GetMouseDragDelta(ImGuiMouseButton_Left).y == 0) {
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
            if (best >= 0) select(best);
        }
        snapNotePlot(SnapPlot::Analysis);
        ImPlot::EndPlot();
    }
}
