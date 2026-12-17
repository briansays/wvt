#include "dsp/measure.h"

#include <algorithm>
#include <cmath>

bool measHasTime(MeasPlot p) { return p != MeasPlot::None && p != MeasPlot::Spectrum; }

bool measHasFreq(MeasPlot p) { return p == MeasPlot::Waterfall || p == MeasPlot::Spectrum; }

bool measSameValue(MeasPlot a, MeasPlot b) {
    auto iq = [](MeasPlot p) { return p == MeasPlot::I || p == MeasPlot::Q; };
    return a != MeasPlot::None && (a == b || (iq(a) && iq(b)));
}

namespace {
const struct {
    MeasPlot p;
    const char* name;
} kNames[] = {{MeasPlot::Waterfall, "waterfall"}, {MeasPlot::Spectrum, "spectrum"}, {MeasPlot::I, "i"}, {MeasPlot::Q, "q"},
              {MeasPlot::AM, "am"},               {MeasPlot::FM, "fm"},             {MeasPlot::PM, "pm"}};
}  // namespace

const char* measPlotName(MeasPlot p) {
    for (const auto& n : kNames)
        if (n.p == p) return n.name;
    return "";
}

MeasPlot measPlotFromName(const std::string& name) {
    for (const auto& n : kNames)
        if (name == n.name) return n.p;
    return MeasPlot::None;
}

ptrdiff_t nearestIndex(const std::vector<double>& xs, double v) {
    if (xs.empty() || !std::isfinite(v)) return -1;
    auto it = std::lower_bound(xs.begin(), xs.end(), v);
    ptrdiff_t i = it - xs.begin();
    if (i >= (ptrdiff_t)xs.size()) i = (ptrdiff_t)xs.size() - 1;
    if (i > 0 && std::fabs(xs[i - 1] - v) <= std::fabs(xs[i] - v)) --i;
    return i;
}

ptrdiff_t snapIndex(const std::vector<double>& xs, const std::vector<double>& ys, double v, double halfWidth,
                    double yHint, double minGain) {
    const ptrdiff_t n = (ptrdiff_t)std::min(xs.size(), ys.size());
    ptrdiff_t best = nearestIndex(xs, v);
    if (best < 0 || best >= n || !std::isfinite(yHint) || !(halfWidth > 0)) return best < n ? best : n - 1;
    ptrdiff_t lo = -1, hi = -1;
    const ptrdiff_t a = std::lower_bound(xs.begin(), xs.begin() + n, v - halfWidth) - xs.begin();
    for (ptrdiff_t i = a; i < n && xs[i] <= v + halfWidth; ++i) {
        if (!std::isfinite(ys[i])) continue;
        if (lo < 0 || ys[i] < ys[lo]) lo = i;
        if (hi < 0 || ys[i] > ys[hi]) hi = i;
    }
    auto dist = [&](ptrdiff_t i) { return std::isfinite(ys[i]) ? std::fabs(ys[i] - yHint) : INFINITY; };
    const ptrdiff_t nearest = best;
    for (ptrdiff_t c : {hi, lo})
        if (c >= 0 && dist(c) < dist(best) && dist(c) + minGain <= dist(nearest)) best = c;
    return best;
}

PeakBand peakBand(const std::vector<double>& f, const std::vector<double>& db, double fLo, double fHi) {
    constexpr double kMinPeakDb = 10;    // a peak less than this over the floor can be noise
    constexpr double kOverFloorDb = 6;   // a bin of the signal is this much over the floor ...
    constexpr double kUnderPeakDb = 40;  // ... and at most this much under the peak
    constexpr int kMinGap = 3;           // bins under the threshold inside a signal: at least this many,
    constexpr double kGapFrac = 0.25;    // or this part of the width so far (the tones of FSK)
    constexpr double kKeep = 0.995;      // of the power in the band

    PeakBand r;
    const ptrdiff_t n = (ptrdiff_t)std::min(f.size(), db.size());
    ptrdiff_t k = -1;
    std::vector<double> v;
    v.reserve((size_t)n);
    for (ptrdiff_t i = 0; i < n; ++i) {
        if (!std::isfinite(db[i])) continue;
        v.push_back(db[i]);
        if (f[i] >= fLo && f[i] <= fHi && (k < 0 || db[i] > db[k])) k = i;
    }
    if (k < 0) return r;
    r.found = true;
    r.peakHz = f[k];
    if (n < 2) return r;

    const auto q = v.begin() + (ptrdiff_t)(v.size() / 4);
    std::nth_element(v.begin(), q, v.end());
    const double floorDb = *q;
    if (db[k] < floorDb + kMinPeakDb) return r;

    // Outward from the peak, across short gaps.
    const double thr = std::max(floorDb + kOverFloorDb, db[k] - kUnderPeakDb);
    auto on = [&](ptrdiff_t i) { return std::isfinite(db[i]) && db[i] > thr; };
    ptrdiff_t lo = k, hi = k;
    for (bool more = true; more;) {
        more = false;
        const ptrdiff_t reach = 1 + std::max<ptrdiff_t>(kMinGap, (ptrdiff_t)(kGapFrac * (double)(hi - lo + 1)));
        for (ptrdiff_t i = std::max<ptrdiff_t>(0, lo - reach); i < lo; ++i)
            if (on(i)) {
                lo = i;
                more = true;
            }
        for (ptrdiff_t i = std::min(n - 1, hi + reach); i > hi; --i)
            if (on(i)) {
                hi = i;
                more = true;
            }
    }

    // Trim the skirts: the band that has kKeep of the power over the noise.
    const double noise = std::pow(10, floorDb / 10);
    auto power = [&](ptrdiff_t i) { return std::isfinite(db[i]) ? std::max(0.0, std::pow(10, db[i] / 10) - noise) : 0.0; };
    double total = 0;
    for (ptrdiff_t i = lo; i <= hi; ++i) total += power(i);
    const double cut = 0.5 * (1 - kKeep) * total;
    for (double cum = power(lo); lo < k && cum < cut; cum += power(lo)) ++lo;
    for (double cum = power(hi); hi > k && cum < cut; cum += power(hi)) --hi;

    const double bin = (f[n - 1] - f[0]) / (double)(n - 1);
    r.lo = f[lo] - bin / 2;
    r.hi = f[hi] + bin / 2;
    r.signal = true;
    return r;
}
