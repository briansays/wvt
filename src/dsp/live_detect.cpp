#include "dsp/live_detect.h"

#include <algorithm>
#include <cmath>

#include "common/ui_util.h"
#include "dsp/detect.h"

// --------------------------------------------------------------------------
// The detector
// --------------------------------------------------------------------------
void LiveDetector::reset() {
    total_ = 0;
    cols_ = 0;
    all_.clear();
    shown_.clear();
    noiseDb_ = -200;
    tooMany_ = false;
}

void LiveDetector::add(const float* lin, int cols, double f0, double f1, int64_t s0, int64_t s1, int ffts) {
    if (cols < 2) return;
    if (cols != cols_ || f0 != f0_ || f1 != f1_) {
        reset();
        cols_ = cols;
        f0_ = f0;
        f1_ = f1;
        // About 8 s at 30 rows/s, and at most 1 M cells.
        cap_ = std::clamp<int64_t>((1 << 20) / cols, 64, 256);
        hist_.assign((size_t)(cap_ * cols), 0.f);
        info_.assign((size_t)cap_, Row());
    }
    const size_t at = (size_t)(total_ % cap_);
    std::copy_n(lin, cols, &hist_[at * (size_t)cols]);
    info_[at] = {s0, s1, std::max(1, ffts)};
    ++total_;
}

void LiveDetector::update(const LiveDetectParams& p, double rate, double bandLo, double bandHi, int64_t keepRows) {
    const int64_t n = std::min(total_, cap_), first = total_ - n;
    if (n < kMinRows || !(rate > 0)) return;

    DetectGrid g;
    g.rows = n;
    g.nfft = cols_;
    g.cell.resize((size_t)(n * cols_));
    int ffts = INT32_MAX;
    for (int64_t r = 0; r < n; ++r) {
        const float* src = &hist_[(size_t)((first + r) % cap_) * (size_t)cols_];
        std::copy_n(src, cols_, g.row(r));
        ffts = std::min(ffts, info(first + r).ffts);
    }
    const double colHz = (f1_ - f0_) / cols_;
    DetectGroupParams gp;
    gp.ka = std::clamp((int)std::ceil((bandLo - f0_) / colHz - 0.5), 0, cols_ - 1);
    gp.kb = std::clamp((int)std::floor((bandHi - f0_) / colHz + 0.5), gp.ka + 1, cols_);
    // The noise floor is that of the whole band: a narrow band can hold only a signal.
    const double noise = detectNoiseFloor(g, 0, cols_, ffts);
    noiseDb_ = 10 * std::log10(std::max(noise, 1e-30));
    gp.thr = noise * std::pow(10.0, p.thresholdDb / 10);
    const double rowS = (double)(info(total_ - 1).s1 - info(first).s0) / (double)n / rate;
    if (p.gapS > 0 && rowS > 0) gp.gapRows = std::clamp<int64_t>(std::llround(p.gapS / rowS), 1, n);
    gp.maxRuns = 200'000;
    std::vector<DetectGroup> groups;
    tooMany_ = detectGroups(g, gp, [] { return false; }, groups) != DetectGroupStatus::Ok;
    if (tooMany_) return;

    // Rows of only a few FFTs: the noise crosses the threshold now and then in
    // one row, so a signal has 2 rows.
    const int64_t minRows = ffts < 4 ? 2 : 1;
    std::vector<LiveSignal> next;
    std::vector<char> claimed(all_.size(), 0);
    for (const DetectGroup& a : groups) {
        if (a.cells < 3 || a.r1 - a.r0 + 1 < minRows) continue;
        int k0 = 0, k1 = 0;
        a.band(k0, k1);
        LiveSignal s;
        s.r0 = first + a.r0;
        s.r1 = first + a.r1 + 1;
        s.s0 = info(s.r0).s0;
        s.s1 = info(s.r1 - 1).s1;
        s.fLo = f0_ + k0 * colHz;
        s.fHi = f0_ + (k1 + 1) * colHz;
        s.fCenter = f0_ + (a.sumK / a.sum + 0.5) * colHz;
        s.peakDb = 10 * std::log10(std::max(a.peak, 1e-30));
        s.snrDb = 10 * std::log10(std::max(a.sum / (double)a.cells / std::max(noise, 1e-30), 1e-30));
        s.active = a.r1 >= n - 1 - gp.gapRows;
        if (a.r0 <= gp.gapRows) {
            // On at the first row held: it is the signal of the last update that
            // was on there in the same band, or its start was not seen.
            s.startKnown = false;
            double best = 0;
            size_t prev = all_.size();
            for (size_t i = 0; i < all_.size(); ++i) {
                const LiveSignal& o = all_[i];
                if (o.r0 > s.r0 || o.r1 < s.r0 - gp.gapRows) continue;
                const double ov = std::min(s.fHi, o.fHi) - std::max(s.fLo, o.fLo) + gp.gapBins * colHz;
                if (ov > best) {
                    best = ov;
                    prev = i;
                }
            }
            if (prev < all_.size()) {
                const LiveSignal& o = all_[prev];
                // It ended, and its start leaves the rows held: keep it as it was.
                if (!o.active && s.r1 <= o.r1 && o.r0 < first) continue;
                claimed[prev] = 1;
                s.r0 = o.r0;
                s.s0 = o.s0;
                s.startKnown = o.startKnown;
            }
        }
        next.push_back(s);
    }
    // Signals that began before the rows held and that no group goes on with: they ended.
    for (size_t i = 0; i < all_.size(); ++i)
        if (!claimed[i] && all_[i].r0 < first) {
            next.push_back(all_[i]);
            next.back().active = false;
        }
    std::erase_if(next, [&](const LiveSignal& s) { return s.r1 < total_ - std::max(keepRows, n); });
    std::sort(next.begin(), next.end(), [](const LiveSignal& x, const LiveSignal& y) { return x.r0 != y.r0 ? x.r0 < y.r0 : x.fLo < y.fLo; });
    all_.swap(next);
    shown_.clear();
    for (const LiveSignal& s : all_)
        if (s.bw() >= p.minBwHz && (double)(s.s1 - s.s0) / rate >= p.minDurS) shown_.push_back(s);
}

// --------------------------------------------------------------------------
// The trigger
// --------------------------------------------------------------------------
void SignalTrigger::arm(int64_t now) {
    armed_ = true;
    recording_ = false;
    armAt_ = now;
}

SignalTrigger::Act SignalTrigger::poll(const std::vector<LiveSignal>& sig, int64_t now, double rate,
                                       const SignalTriggerParams& p, bool recActive) {
    if (!armed_) return Act::None;
    auto counts = [&](const LiveSignal& s) { return s.startKnown && s.s0 >= armAt_; };
    if (recording_) {
        if (!recActive) {
            // It ended by itself (the time limit) or the user stopped it: a
            // signal that is still on does not start another one.
            recording_ = false;
            armAt_ = now;
            return Act::None;
        }
        for (const LiveSignal& s : sig)
            if (counts(s)) lastOn_ = std::max(lastOn_, s.active ? now : s.s1);
        if ((double)(now - lastOn_) <= p.afterS * rate) return Act::None;
        recording_ = false;
        armAt_ = lastOn_;
        return Act::Stop;
    }
    if (recActive) {
        armAt_ = now;
        return Act::None;
    }
    for (const LiveSignal& s : sig) {
        if (!counts(s)) continue;
        signal_ = s;
        startAt_ = std::max<int64_t>(0, s.s0 - std::llround(p.beforeS * rate));
        lastOn_ = std::max(s.s1, s.active ? now : s.s1);
        recording_ = true;
        return Act::Start;
    }
    return Act::None;
}

// --------------------------------------------------------------------------
// Options
// --------------------------------------------------------------------------
bool liveSignalOptions(const std::string& list, LiveDetectParams& d, SignalTriggerParams& t, int& count, std::string& err) {
    for (size_t a = 0; a < list.size();) {
        const size_t e = std::min(list.find(',', a), list.size());
        const std::string kv = list.substr(a, e - a);
        a = e + 1;
        if (kv.empty()) continue;
        const size_t q = kv.find('=');
        const std::string key = kv.substr(0, q);
        double v = 0;
        if (q == std::string::npos || !parseSI(kv.substr(q + 1).c_str(), v) || !std::isfinite(v)) {
            err = "'" + kv + "' is not KEY=NUMBER";
            return false;
        }
        const struct {
            const char* key;
            double* to;
            double lo, hi;
        } keys[] = {{"threshold", &d.thresholdDb, 3, 100}, {"min-bw", &d.minBwHz, 0, 1e12}, {"min-duration", &d.minDurS, 0, 3600},
                    {"gap", &d.gapS, 0, 60},                {"before", &t.beforeS, 0, 60},   {"after", &t.afterS, 0, 3600}};
        if (key == "count") {
            if (v < 0 || v > 1e6 || v != std::floor(v)) {
                err = "count wants a whole number from 0 (no limit) to 1000000";
                return false;
            }
            count = (int)v;
            continue;
        }
        const auto* k = std::find_if(std::begin(keys), std::end(keys), [&](const auto& x) { return key == x.key; });
        if (k == std::end(keys)) {
            err = "unknown key '" + key + "' (threshold, min-bw, min-duration, gap, before, after, count)";
            return false;
        }
        if (v < k->lo || v > k->hi) {
            err = key + " wants " + fmtSI(k->lo, "", 4) + " to " + fmtSI(k->hi, "", 4);
            return false;
        }
        *k->to = v;
    }
    return true;
}
