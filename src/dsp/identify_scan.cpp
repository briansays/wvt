// The identification of all the signals in a part of a file (identify_scan.h).
#include "dsp/identify_scan.h"

#include <algorithm>
#include <chrono>
#include <cmath>

#include "dsp/detect.h"

namespace {
// A narrow channel has few samples for each second of the file, so without a
// limit one signal could read the whole of a long recording.
constexpr int64_t kMaxInput = int64_t(1) << 25;

double energy(const Detection& d) { return std::pow(10.0, d.powerDb / 10) * d.duration(); }

// Is v a side lobe of a burst: much weaker, near it, and on only while it is on?
// A burst that fills all of the time [t0, t1) tells nothing: each other signal is on "while it is on".
bool sideLobe(const Detection& v, const std::vector<Detection>& all, double t0, double t1, double rowS) {
    for (const Detection& u : all) {
        if (u.t0 > v.t1) break;  // in time order
        if (v.powerDb < u.powerDb - 20 && std::abs(v.fCenter - u.fCenter) < 3 * u.bw() && v.t0 >= u.t0 - 1.5 * rowS &&
            v.t1 <= u.t1 + 1.5 * rowS && (u.t0 > t0 + 2 * rowS || u.t1 < t1 - 2 * rowS))
            return true;
    }
    return false;
}

// Is a signal that is not much weaker in the band of s, for a fifth of the time that s is on?
bool crowded(const IdentScanSignal& s, const std::vector<Detection>& all) {
    double on = 0, shared = 0;
    for (const Detection& u : s.on) {
        on += u.duration();
        for (const Detection& v : all) {
            if (v.t0 >= u.t1) break;  // in time order
            const bool own = v.group == u.group;
            if (own || v.fCenter < u.fLo || v.fCenter > u.fHi || v.powerDb < u.powerDb - 10) continue;
            shared += std::max(0.0, std::min(u.t1, v.t1) - std::max(u.t0, v.t0));
        }
    }
    return shared > 0.2 * on;
}
}  // namespace

const Detection& IdentScanSignal::strongest() const {
    return *std::max_element(on.begin(), on.end(), [](const Detection& a, const Detection& b) { return energy(a) < energy(b); });
}

int IdentScanRes::identified() const {
    return (int)std::count_if(sig.begin(), sig.end(), [](const IdentScanSignal& s) { return !s.ident.forms.empty(); });
}

std::vector<std::vector<Detection>> identGroup(const std::vector<Detection>& sig, double rbwHz) {
    std::vector<std::vector<Detection>> out;
    for (const Detection& d : sig) {
        std::vector<Detection>* best = nullptr;
        double bestOff = INFINITY;
        for (auto& g : out) {
            const Detection& l = g.back();
            const double wide = std::max(d.bw(), l.bw()), narrow = std::min(d.bw(), l.bw());
            const double off = std::abs(d.fCenter - l.fCenter);
            if (d.t0 < l.t1 || off > std::max(0.2 * wide, rbwHz) || wide > 2 * narrow + 2 * rbwHz ||
                std::abs(d.powerDb - l.powerDb) > 6 || off >= bestOff)
                continue;
            best = &g;
            bestOff = off;
        }
        if (best) best->push_back(d);
        else out.push_back({d});
    }
    return out;
}

std::shared_ptr<IdentScanRes> identifyScan(const IdentScanReq& r, const CancelFn& cancelled, Progress* progress) {
    const auto start = std::chrono::steady_clock::now();
    auto res = std::make_shared<IdentScanRes>();
    res->req = r;
    AnaReq q;
    q.kind = AnaKind::Detect;
    q.reg.src = r.src;
    q.reg.s0 = r.s0;
    q.reg.s1 = r.s1;
    q.detect = r.detect;
    const auto found = computeAnalysis(q, cancelled, progress);
    if (!found) return nullptr;
    res->err = found->err;
    if (!res->err.empty()) return res;
    const DetectRes& d = found->detect;
    res->more = d.truncated;
    std::vector<Detection> in;
    for (const Detection& u : d.sig)
        if (r.bandHi <= r.bandLo || (u.fCenter >= r.bandLo && u.fCenter <= r.bandHi)) {
            if (sideLobe(u, d.sig, d.tLo, d.tHi, d.rowS)) ++res->skipped;
            else in.push_back(u);
        }

    std::vector<IdentScanSignal> todo;
    for (auto& g : identGroup(in, d.rbwHz)) {
        IdentScanSignal s;
        s.on = std::move(g);
        todo.push_back(std::move(s));
    }
    auto total = [](const IdentScanSignal& s) {
        double e = 0;
        for (const Detection& u : s.on) e += energy(u);
        return e;
    };
    std::stable_sort(todo.begin(), todo.end(), [&](const IdentScanSignal& a, const IdentScanSignal& b) { return total(a) > total(b); });

    // Strong keying makes many weak blips beside it, so more are tried than are wanted.
    const size_t most = 4 * (size_t)std::max(0, r.maxSignals);
    if (todo.size() > most) {
        todo.resize(most);
        res->more = true;
    }
    if (progress) progress->reset((int64_t)todo.size());
    for (IdentScanSignal& s : todo) {
        if ((int)res->sig.size() >= r.maxSignals) {
            res->more = true;
            break;
        }
        if (progress) progress->add(1);
        // First the strongest burst alone, for its band: the detection's is that
        // of all the cells over the threshold, and the edges of a strong burst
        // make it several times too wide.
        const Detection& u = s.strongest();
        AnaReq a;
        a.kind = AnaKind::Identify;
        a.reg = detectRegion(q.reg, d, u, AnaKind::Identify, r.lo, r.hi);
        a.reg.s1 = std::min(a.reg.s1, a.reg.s0 + kMaxInput);
        auto one = computeAnalysis(a, cancelled);
        if (!one) return nullptr;
        if (!one->err.empty()) {
            ++res->skipped;
            continue;
        }
        const IdentFeatures& f = one->ident.feat;
        const double width = std::max(2 * f.bwHz, 4 * d.rbwHz);
        const bool narrow = width < 0.75 * a.reg.chanBw;
        if (narrow) {
            a.reg.chanBw = width;
            a.reg.chanOffset = f.centerHz - r.src.fc;
        }
        // Then all of its time, which also shows how the bursts repeat.
        if (s.on.size() > 1) {
            const double m = std::max(0.1 * u.duration(), 2 * d.rowS);
            auto s0 = (int64_t)std::llround((s.t0() - m) * r.src.fs), s1 = (int64_t)std::llround((s.t1() + m) * r.src.fs);
            // Too long: from the strongest burst on, or the last part that is long enough.
            if (s1 - s0 > kMaxInput) {
                s0 = std::min((int64_t)std::llround((u.t0 - m) * r.src.fs), s1 - kMaxInput);
                s1 = s0 + kMaxInput;
            }
            a.reg.s0 = std::clamp(s0, r.lo, r.hi);
            a.reg.s1 = std::clamp(s1, a.reg.s0, r.hi);
        }
        if (narrow || s.on.size() > 1) {
            auto two = computeAnalysis(a, cancelled);
            if (!two) return nullptr;
            if (two->err.empty()) one = std::move(two);
            else a.reg = one->req.reg;
        }
        s.reg = a.reg;
        s.ident = std::move(one->ident);
        s.crowded = crowded(s, in);
        if (s.crowded) {
            for (IdentGuess& g : s.ident.forms) g.level = IdentLevel::Low;
            for (IdentMatch& g : s.ident.matches) g.level = IdentLevel::Low;
            s.ident.notes.push_back("Another signal is in its band. Zoom in to a time without it, and identify again.");
        }
        res->sig.push_back(std::move(s));
    }
    res->seconds = std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
    return res;
}

std::string identLabel(const IdentScanSignal& s) {
    if (s.ident.forms.empty()) return "unknown";
    const IdentGuess& g = s.ident.forms[0];
    // The form and its first value.
    std::string t = g.text.substr(0, g.text.find(',', std::min(g.text.size(), g.text.find(',')) + 1));
    if (g.level == IdentLevel::Low) t += " ?";
    if (!s.ident.matches.empty() && s.ident.matches[0].level == IdentLevel::High) t = s.ident.matches[0].name + ": " + t;
    return t;
}
