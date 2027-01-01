#include "dsp/identify.h"

#include <algorithm>
#include <cmath>
#include <numeric>

#include "common/ui_util.h"

namespace {

constexpr double kTiny = 1e-30;
double dB(double p) { return 10.0 * std::log10(std::max(p, kTiny)); }

double quantile(std::vector<double> v, double q) {
    if (v.empty()) return NAN;
    const size_t k = std::min(v.size() - 1, (size_t)std::llround(q * (double)(v.size() - 1)));
    std::nth_element(v.begin(), v.begin() + (ptrdiff_t)k, v.end());
    return v[k];
}
// The median, and the difference from it that 80 % of the values are within,
// relative to it. (The median difference is 0 for bits: half of the runs are one bit.)
double medianSpread(const std::vector<double>& v, double& spread) {
    const double m = quantile(v, 0.5);
    std::vector<double> d;
    d.reserve(v.size());
    for (double x : v) d.push_back(std::abs(x - m));
    spread = m > 0 ? quantile(d, 0.8) / m : NAN;
    return m;
}

// The gain of the channel filter (power) at f (Hz from its center).
struct FilterGain {
    std::vector<float> h;
    double fs = 1;
    explicit FilterGain(const IdentInput& in) : fs(in.filterRate) {
        if (in.chanBw > 0 && in.taps > 0 && fs > 0) h = designLowpass(in.taps, 0.5 * in.chanBw / fs);
    }
    double operator()(double f) const {
        if (h.empty()) return 1;
        const auto mid = (double)(h.size() - 1) / 2;
        const double w = 2 * M_PI * f / fs;
        double s = 0;
        for (size_t i = 0; i < h.size(); ++i) s += h[i] * std::cos(w * ((double)i - mid));
        return s * s;
    }
};

// A spectrum: power of each bin (fftshifted), and the FFTs averaged.
struct Psd {
    std::vector<double> p;
    double bin = 1;
    int64_t count = 1;
    int n() const { return (int)p.size(); }
    double freq(int k) const { return (k - n() / 2) * bin; }
};
Psd spectrumOf(const cf* x, int64_t n, int nfft, double rate) {
    Psd s;
    std::vector<double> mx, mn;
    s.count = std::max<int64_t>(1, welchPsd(x, n, nfft, (int)WindowType::BlackmanHarris, 0.5, s.p, mx, mn));
    s.bin = rate / nfft;
    return s;
}

// The band [a, b] of bins around the signal that has `part` of the power over the noise.
void occupied(const std::vector<double>& over, double part, int& a, int& b) {
    const double total = std::accumulate(over.begin(), over.end(), 0.0);
    const double cut = 0.5 * (1 - part) * total;
    a = 0;
    b = (int)over.size() - 1;
    for (double s = 0; a < b && (s += over[(size_t)a]) < cut;) ++a;
    for (double s = 0; b > a && (s += over[(size_t)b]) < cut;) --b;
}

// The part of y around f0 (Hz), `width` wide (flat to 80 % of it), moved to 0
// Hz, at a rate of at least 4 x width where y has that. One FFT, and one back.
std::vector<cf> zoom(const std::vector<cf>& y, double rate, double f0, double width, double& outRate) {
    const int N = nextPow2((int64_t)y.size());
    std::vector<cf> X((size_t)N, cf(0, 0));
    std::copy(y.begin(), y.end(), X.begin());
    getFFT(N)->forward(X.data());
    const double bin = rate / N;
    const int M = std::clamp(nextPow2((int64_t)std::ceil(4 * width / bin)), 64, N);
    const auto c = (int64_t)std::llround(f0 / bin);
    std::vector<cf> Z((size_t)M, cf(0, 0));
    const double half = 0.5 * width / bin;
    for (int k = -M / 2; k < M / 2; ++k) {
        const double u = std::abs((double)k) / half;
        if (u >= 1 && 2 * half < M) continue;
        const double g = u <= 0.8 ? 1 : 0.5 * (1 + std::cos(M_PI * std::min(1.0, (u - 0.8) / 0.2)));
        Z[(size_t)((k + M) % M)] = X[(size_t)(((c + k) % N + N) % N)] * (float)(g / N);
    }
    for (cf& v : Z) v = std::conj(v);
    getFFT(M)->forward(Z.data());
    for (cf& v : Z) v = std::conj(v);
    outRate = rate * M / N;
    Z.resize(std::clamp<size_t>((size_t)((double)y.size() * M / N), 1, (size_t)M));
    return Z;
}

// --- bursts -------------------------------------------------------------
struct Run {
    int64_t a = 0, b = 0;
    int64_t len() const { return b - a; }
};
// The runs of z that are on, when its power has an on and an off level with
// little between them. w: the length to smooth the power over.
// strong: only the strongest level, at most 8 dB down (pulses that have echoes).
bool findRuns(const std::vector<cf>& z, int w, bool strong, std::vector<Run>& runs) {
    const auto n = (int64_t)z.size();
    runs.clear();
    if (n < 32) return false;
    std::vector<float> p((size_t)n);
    for (int64_t k = 0; k < n; ++k) p[(size_t)k] = std::norm(z[(size_t)k]);
    movingAverage(p, w);
    std::vector<double> d;
    const int64_t step = std::max<int64_t>(1, n / 200000);
    for (int64_t k = 0; k < n; k += step) d.push_back(dB(p[(size_t)k]));
    const double hi = quantile(d, 0.998), lo = quantile(d, 0.04);
    if (hi - lo < 9) return false;
    double th = std::pow(10, (hi - 8) / 10);
    if (!strong) {
        // Two levels: the means of the two parts, in dB.
        double t = 0.5 * (hi + lo), on = hi, off = lo;
        for (int it = 0; it < 12; ++it) {
            double s0 = 0, s1 = 0;
            int64_t n0 = 0, n1 = 0;
            for (double v : d) {
                if (v > t) { s1 += v; ++n1; } else { s0 += v; ++n0; }
            }
            if (!n0 || !n1) return false;
            on = s1 / (double)n1;
            off = s0 / (double)n0;
            t = 0.5 * (on + off);
        }
        if (on - off < 7) return false;
        int64_t mid = 0, offN = 0;
        for (double v : d) {
            mid += std::abs(v - t) < 0.18 * (on - off);
            offN += v < t;
        }
        const auto nd = (double)d.size();
        if ((double)mid > 0.16 * nd || (double)offN < 0.06 * nd) return false;
        th = std::pow(10, t / 10);
    }
    for (int64_t k = 0; k < n;) {
        if (p[(size_t)k] <= th) {
            ++k;
            continue;
        }
        Run r{k, k};
        while (k < n && p[(size_t)k] > th) ++k;
        r.b = k;
        if (!runs.empty() && r.a - runs.back().b < std::max(2, w / 2)) runs.back().b = r.b;
        else runs.push_back(r);
    }
    std::erase_if(runs, [&](const Run& r) { return r.len() < std::max(2, w / 2); });
    return !runs.empty();
}

// --- levels ---------------------------------------------------------------
// The RMS distance of v to the nearest of k levels at equal spacing, over half
// the spacing: under 0.35 for real levels, 0.58 for values that are spread evenly.
double levelError(const std::vector<double>& v, int k, double& spacing) {
    const double lo = quantile(v, 0.03), hi = quantile(v, 0.97);
    spacing = (hi - lo) / (k - 1);
    double base = lo;
    if (!(spacing > 0)) return 1;
    for (int it = 0; it < 20; ++it) {  // the least-squares line: value = base + index * spacing
        double n = 0, si = 0, sv = 0, sii = 0, siv = 0;
        for (double x : v) {
            const double i = std::clamp(std::round((x - base) / spacing), 0.0, k - 1.0);
            n += 1, si += i, sv += x, sii += i * i, siv += i * x;
        }
        const double den = n * sii - si * si;
        if (!(den > 0)) return 1;
        const double b = (n * siv - si * sv) / den;
        if (!(b > 0)) return 1;
        base = (sv - b * si) / n;
        spacing = b;
    }
    double e = 0;
    std::vector<int> cnt((size_t)k, 0);
    for (double x : v) {
        const double i = std::clamp(std::round((x - base) / spacing), 0.0, k - 1.0);
        e += (x - base - i * spacing) * (x - base - i * spacing);
        ++cnt[(size_t)i];
    }
    for (int c : cnt)
        if (c < (k == 2 ? 0.1 : 0.04) * (double)v.size()) return 1;
    return std::sqrt(e / (double)v.size()) / (0.5 * spacing);
}

// What the values at the symbols show, for one symbol rate.
struct SymbolLook {
    int levels = 0;
    double spacing = NAN, error = 1;   // FSK: Hz
    double r[4] = {0, 0, 0, 0};        // PSK: the fit to 1, 2, 4, 8 phases
    double kurt = NAN;
};
// The fit that the noise leaves of a perfect one: the error of a phase step,
// of variance nsr, counts `phases` times.
double phaseFitLeft(int phases, double nsr) { return std::exp(-0.5 * phases * phases * nsr); }
// fbw: the bandwidth of s (Hz), noise: its noise power.
SymbolLook lookAtSymbols(const std::vector<cf>& s, const std::vector<double>& cyc, double rate, double baud, double fbw, double noise) {
    SymbolLook L;
    const double sps = rate / baud;
    const auto n = (double)s.size();
    const double half = std::max(0.5, sps / 4);  // values are means over half a symbol
    const int N = (int)std::min(8000.0, (n - 2 * half - 2) / sps - 1);
    if (N < 24) return L;
    std::vector<std::complex<double>> acc(s.size() + 1, 0.0);
    for (size_t k = 0; k < s.size(); ++k) acc[k + 1] = acc[k] + std::complex<double>(s[k]);
    auto at = [](const auto& v, double x) {  // between the samples
        x = std::clamp(x, 0.0, (double)v.size() - 1.001);
        const auto i = (size_t)x;
        const double f = x - (double)i;
        return v[i] * (1 - f) + v[i + 1] * f;
    };
    constexpr int kPhases = 16;
    double minStd = INFINITY, bestR = 0;
    struct Lv { double e = 1, sp = NAN; } two, four;
    std::vector<double> fr((size_t)N);
    std::vector<std::complex<double>> v((size_t)N);
    for (int ph = 0; ph < kPhases; ++ph) {
        const double t0 = half + 1 + sps * ph / kPhases;
        double m = 0, m2 = 0;
        for (int k = 0; k < N; ++k) {
            const double t = t0 + k * sps;
            fr[(size_t)k] = (at(cyc, t + half) - at(cyc, t - half)) / (2 * half) * rate;
            m += fr[(size_t)k];
            m2 += fr[(size_t)k] * fr[(size_t)k];
            v[(size_t)k] = (at(acc, t + half + 0.5) - at(acc, t - half + 0.5)) / (2 * half);
        }
        m /= N;
        minStd = std::min(minStd, std::sqrt(std::max(0.0, m2 / N - m * m)));
        double sp = 0;
        const double e2 = levelError(fr, 2, sp);
        if (e2 < two.e) two = {e2, sp};
        const double e4 = levelError(fr, 4, sp);
        if (e4 < four.e) four = {e4, sp};
        // The phase steps from symbol to symbol: a carrier offset turns all of them alike.
        double r[4];
        for (int q = 0; q < 4; ++q) {
            std::complex<double> sum = 0;
            for (int k = 1; k < N; ++k) sum += std::polar(1.0, (1 << q) * std::arg(v[(size_t)k] * std::conj(v[(size_t)k - 1])));
            r[q] = std::abs(sum) / (N - 1);
            L.r[q] = std::max(L.r[q], r[q]);
        }
        const double rb = std::max({r[1], r[2], r[3]});
        if (rb > bestR) {
            bestR = rb;
            double p2 = 0, p4 = 0;
            for (const auto& c : v) p2 += std::norm(c), p4 += std::norm(c) * std::norm(c);
            p2 /= N, p4 /= N;
            const double nz = noise * std::min(1.0, 2 * baud / fbw), S = p2 - nz;
            L.kurt = S > 0.2 * p2 ? std::max(1.0, (p4 - 4 * S * nz - 2 * nz * nz) / (S * S)) : NAN;
        }
    }
    // Without the loss to the noise, where the fit is over what chance gives.
    double p = 0;
    for (const cf& c : s) p += std::norm(c);
    p /= n;
    const double nz = noise * std::min(1.0, 2 * baud / fbw), nsr = nz / std::max(0.05 * p, p - noise);
    for (int q = 0; q < 4; ++q)
        if (L.r[q] > 5 / std::sqrt((double)N)) L.r[q] = std::min(1.0, L.r[q] / std::max(0.2, phaseFitLeft(1 << q, nsr)));
    // PSK with sharp edges has no frequency steps at the centers of its symbols; FSK has them everywhere.
    if (minStd > 0.09 * baud) {
        const bool f4 = four.e < 0.42 && four.e < 0.75 * two.e;
        if (f4 || two.e < 0.45) {
            L.levels = f4 ? 4 : 2;
            L.error = f4 ? four.e : two.e;
            L.spacing = f4 ? four.sp : two.sp;
        }
    }
    return L;
}

// --- frequency slope ----------------------------------------------------------
// The slope of the frequency over windows of different lengths: a chirp has
// the same size of slope nearly all the time.
void findChirp(const std::vector<double>& cyc, double rate, IdentFeatures& f) {
    const auto n = (int64_t)cyc.size() - 1;
    for (int64_t L = 16; L <= n / 2; L *= 2) {
        const int64_t h = L / 2, step = std::max<int64_t>(1, std::max(L / 4, (n - L) / 4000));
        std::vector<double> sl, mag;
        for (int64_t k = 0; k + L <= n; k += step) {
            const double a = (cyc[(size_t)(k + h)] - cyc[(size_t)k]) / (double)h;
            const double b = (cyc[(size_t)(k + L)] - cyc[(size_t)(k + h)]) / (double)h;
            sl.push_back((b - a) / (double)h);
            mag.push_back(std::abs(sl.back()));
        }
        if (sl.size() < 9) break;  // a few windows agree by chance
        const double m = quantile(mag, 0.5);
        if (m * (double)L * (double)L < 3) continue;  // less than a chirp: the phase bends by too little
        int64_t in = 0, up = 0;
        for (double v : sl)
            if (std::abs(std::abs(v) - m) < 0.2 * m) {
                ++in;
                up += v > 0;
            }
        const double fit = (double)in / (double)sl.size();
        if (!(fit <= f.chirpFit)) {
            f.chirpFit = fit;
            f.chirpHzPerS = m * rate * rate;
            f.chirpDir = (double)up > 0.9 * (double)in ? 1 : (double)up < 0.1 * (double)in ? -1 : 0;
        }
    }
}

// --- repeats (the cyclic prefix of OFDM) -----------------------------------------
void findPrefix(const std::vector<cf>& s, double rate, double bw, IdentFeatures& f) {
    const auto n = (int64_t)s.size();
    const int nf = std::clamp(nextPow2(n / 4), 256, 1 << 18);
    if (n < nf) return;
    const int hop = nf / 2;  // zero padded: the lags to nf / 2 do not wrap
    std::vector<double> P((size_t)nf, 0.0);
    std::vector<cf> b((size_t)nf);
    auto fft = getFFT(nf);
    int64_t used = 0;
    // conj(FFT of half a block) x FFT of the full block that starts there: each lag has the same number of products
    std::vector<std::complex<double>> C((size_t)nf, 0.0);
    std::vector<cf> a((size_t)nf);
    for (int64_t k = 0; k + nf <= n; k += hop) {
        std::fill(a.begin(), a.end(), cf(0, 0));
        std::copy(s.begin() + k, s.begin() + k + hop, a.begin());
        std::copy(s.begin() + k, s.begin() + k + nf, b.begin());
        fft->forward(a.data());
        fft->forward(b.data());
        for (int i = 0; i < nf; ++i) C[(size_t)i] += std::complex<double>(std::conj(a[(size_t)i]) * b[(size_t)i]);
        used += hop;
    }
    if (!used) return;
    double top = 0;
    for (const auto& c : C) top = std::max(top, std::abs(c));
    for (int i = 0; i < nf; ++i) a[(size_t)i] = cf(std::conj(C[(size_t)i]) / std::max(kTiny, top));
    fft->forward(a.data());
    const double r0 = std::abs(a[0]);
    const auto first = (int64_t)std::ceil(12 * rate / bw);  // after the correlation of the band itself
    if (!(r0 > 0) || first + 16 > hop) return;
    std::vector<double> r;
    int64_t best = first;
    for (int64_t k = first; k < hop; ++k) {
        r.push_back(std::abs(a[(size_t)k]) / r0);
        if (std::abs(a[(size_t)k]) > std::abs(a[(size_t)best])) best = k;
    }
    const double med = quantile(r, 0.5);  // of a Rayleigh distribution: 1.18 sigma
    f.ofdmUsefulS = (double)best / rate;
    f.ofdmCorr = std::abs(a[(size_t)best]) / r0;
    f.ofdmSigma = f.ofdmCorr / std::max(kTiny, med / 1.1774);
}

std::string num(double v, const char* fmt) {
    char b[48];
    snprintf(b, sizeof b, fmt, v);
    return b;
}
}  // namespace

double identGrade(double x, double a, double b) {
    if (!std::isfinite(x)) return 0;
    return std::clamp((x - a) / (b - a), 0.0, 1.0);
}

// --------------------------------------------------------------------------
// 1. The features
// --------------------------------------------------------------------------
bool identifyMeasure(const std::vector<cf>& y, const IdentInput& in, IdentRes& out, std::string& err, const CancelFn& cancelled) {
    IdentFeatures& f = out.feat;
    f = IdentFeatures();
    const auto n = (int64_t)y.size();
    if (n < 256) {
        err = "The region is too short to identify a signal. Select a longer region.";
        return true;
    }
    // The spectrum of all of it, corrected for the channel filter, in the channel.
    const int nfft = std::clamp(nextPow2(n / 16), 128, 8192);
    Psd s = spectrumOf(y.data(), n, nfft, in.rate);
    const FilterGain gain(in);
    int ka = 0, kb = nfft - 1;
    if (in.chanBw > 0) {
        const double half = 0.46 * in.chanBw / s.bin;
        ka = std::clamp((int)std::ceil(nfft / 2 - half), 0, nfft - 1);
        kb = std::clamp((int)std::floor(nfft / 2 + half), ka, nfft - 1);
    }
    std::vector<double> p;
    for (int k = ka; k <= kb; ++k) {
        p.push_back(s.p[(size_t)k] / std::max(0.05, gain(s.freq(k))));
        out.f.push_back(in.center + s.freq(k));
        out.psdDb.push_back(dB(p.back()));
    }
    if (p.size() < 8) {
        err = "The channel is too narrow for the length of the region. Make one of them larger.";
        return true;
    }
    if (!(*std::max_element(p.begin(), p.end()) > 1e-25)) {
        err = "The region has no signal.";
        return true;
    }
    if (cancelled()) return false;
    // The noise floor: the 10th percentile. It is under the mean, by less when more FFTs are averaged.
    const double sd = 1 / std::sqrt(std::max(1.0, 0.6 * (double)s.count));
    const double floor = quantile(p, 0.1) / std::max(0.2, 1 - 1.28 * std::min(0.6, sd));
    std::vector<double> over(p.size());
    // A bin counts when it, or the mean around it, is over what the noise does in all of the bins.
    std::vector<float> around(p.begin(), p.end());
    movingAverage(around, 17);
    for (size_t k = 0; k < p.size(); ++k)
        over[k] = p[k] > floor * (1 + 5 * sd + 6 * sd * sd) || (p[k] > floor && around[k] > floor * (1.1 + 1.3 * sd)) ? p[k] - floor : 0;
    if (!(std::accumulate(over.begin(), over.end(), 0.0) > 0)) {
        err = "There is no signal over the noise floor in the region.";
        return true;
    }
    {  // Is it more than the noise does by chance: one bin, or a 32nd of the band?
        const double top = *std::max_element(p.begin(), p.end());
        std::vector<float> wide(p.begin(), p.end());
        movingAverage(wide, std::max(1, (int)p.size() / 32));
        const double broad = *std::max_element(wide.begin(), wide.end());
        const double sdw = sd / std::sqrt(std::max(1.0, (double)p.size() / 32));
        if (top < floor * (1 + 5.5 * sd + 10 * sd * sd) && broad < floor * (1.15 + 6 * sdw)) {
            err = "There is no signal over the noise floor in the region. A signal that fills all of the channel looks the same: make the channel wider.";
            return true;
        }
    }
    int a = 0, b = 0;
    occupied(over, 0.99, a, b);
    {  // A strong carrier has nearly all the power: then the band is that of its sidebands.
        const size_t pk = (size_t)(std::max_element(p.begin(), p.end()) - p.begin());
        std::vector<double> side = over;
        double line = 0;
        for (size_t k = pk >= 4 ? pk - 4 : 0; k < std::min(p.size(), pk + 5); ++k) line += side[k], side[k] = 0;
        const double rest = std::accumulate(side.begin(), side.end(), 0.0);
        if (line > rest && rest > 0.002 * line) {
            int a2 = 0, b2 = 0;
            occupied(side, 0.97, a2, b2);
            a = std::min(a, a2);
            b = std::max(b, b2);
        }
    }
    // Separate bands: runs of bins over the floor, apart by more than they are wide.
    {
        const double strong = 0.003 * *std::max_element(over.begin(), over.end());
        struct Band { int a, b; double p; };
        std::vector<Band> bands;
        for (int k = a; k <= b; ++k) {
            if (!(over[(size_t)k] > strong)) continue;
            if (!bands.empty() && k - bands.back().b <= std::max(6, (bands.back().b - bands.back().a) / 4)) {
                bands.back().b = k;
                bands.back().p += over[(size_t)k];
            } else {
                bands.push_back({k, k, over[(size_t)k]});
            }
        }
        double most = 0;
        for (const Band& q : bands) most = std::max(most, q.p);
        f.islands = (int)std::count_if(bands.begin(), bands.end(), [&](const Band& q) { return q.p > 0.03 * most; });
    }
    const double fa = s.freq(ka + a) - s.bin / 2, fb = s.freq(ka + b) + s.bin / 2;
    f.bwHz = fb - fa;
    f.centerHz = in.center + 0.5 * (fa + fb);
    double inBand = 0;
    for (int k = a; k <= b; ++k) inBand += p[(size_t)k];
    const double nb = floor * (b - a + 1);
    f.snrDb = inBand > nb ? dB((inBand - nb) / nb) : -20;
    const double density = floor / (windowEnbw((int)WindowType::BlackmanHarris, nfft) * s.bin);  // noise power in 1 Hz

    // The signal alone, at a rate that fits it.
    double rate = in.rate;
    const double width = std::min(1.7 * f.bwHz + 2 * s.bin, in.rate);
    std::vector<cf> z = zoom(y, in.rate, 0.5 * (fa + fb), width, rate);
    if (cancelled()) return false;
    const double fbw = 0.9 * width, noise = density * fbw;

    // mean |x|^4 / (mean |x|^2)^2 and the mean power, both without the noise
    auto kurtosis = [&](const cf* v, int64_t len, double& power) {
        double p2 = 0, p4 = 0;
        for (int64_t k = 0; k < len; ++k) {
            const double q = std::norm(v[k]);
            p2 += q;
            p4 += q * q;
        }
        p2 /= (double)len, p4 /= (double)len;
        power = std::max(0.05 * p2, p2 - noise);
        return std::max(0.5, (p4 - 4 * power * noise - 2 * noise * noise) / (power * power));
    };
    // No faster symbols than the band can have. Above it the detectors have no noise, and each line looks strong.
    const double fastest = std::min(0.45 * rate, 1.5 * f.bwHz);
    std::vector<Run> runs;
    Run seg{0, (int64_t)z.size()};
    const int smooth = std::max(3, (int)std::lround(1.5 * rate / f.bwHz));
    f.gated = findRuns(z, smooth, false, runs);
    double all = 0;
    f.allKurt = kurtosis(z.data(), (int64_t)z.size(), all);
    if (!f.gated && f.allKurt > 3.5 && findRuns(z, smooth, true, runs) && runs.size() >= 4) {
        std::vector<double> len;
        len.reserve(runs.size());
        for (const Run& u : runs) len.push_back((double)u.len());
        double spread = 1;
        medianSpread(len, spread);
        f.gated = spread < 0.1;  // all the same: pulses, not the peaks of speech
    }
    if (f.gated) {
        // Short bursts that are not flat: the envelope of speech or of many carriers, not keying.
        const Run& q = *std::max_element(runs.begin(), runs.end(), [](const Run& u, const Run& v) { return u.len() < v.len(); });
        double S = 0;
        const int64_t edge = q.len() / 8;
        std::vector<double> len;
        len.reserve(runs.size());
        for (const Run& u : runs) len.push_back((double)u.len() * f.bwHz / rate);
        if (runs.size() >= 3 && quantile(len, 0.5) < 60 && kurtosis(&z[(size_t)(q.a + edge)], q.len() - 2 * edge, S) > 1.6) f.gated = false;
    }
    if (f.gated) {
        f.bursts = (int)runs.size();
        int64_t onN = 0;
        std::vector<double> w, pri;
        for (size_t k = 0; k < runs.size(); ++k) {
            onN += runs[k].len();
            // The ends of the region can cut a burst.
            if (runs[k].a > 0 && runs[k].b < (int64_t)z.size()) w.push_back((double)runs[k].len() / rate);
            if (k && runs[k - 1].a > 0) pri.push_back((double)(runs[k].a - runs[k - 1].a) / rate);
        }
        f.duty = (double)onN / (double)z.size();
        if (w.empty()) w.push_back((double)runs[0].len() / rate);
        f.widthS = medianSpread(w, f.widthSpread);
        if (!pri.empty()) f.priS = medianSpread(pri, f.priSpread);
        seg = *std::max_element(runs.begin(), runs.end(), [](const Run& q, const Run& r) { return q.len() < r.len(); });
        const int64_t trim = std::min<int64_t>(seg.len() / 10, (int64_t)std::ceil(rate / f.bwHz));
        seg.a += trim;
        seg.b -= trim;
        // The clock of on-off keying: in the steps of the envelope of all of it.
        if (f.bursts >= 6) {
            std::vector<float> env(z.size()), e(z.size(), 0.f);
            for (size_t k = 0; k < z.size(); ++k) env[k] = std::abs(z[k]);
            const auto h = (size_t)std::max(1L, std::lround(0.5 * rate / f.bwHz));
            movingAverage(env, (int)h | 1);
            for (size_t k = h; k < z.size(); ++k) e[k] = std::abs(env[k] - env[k - h]);
            double line = 0;
            const double r = strongestLine(e, rate, std::max(0.2 / f.widthS, 8 * rate / (double)z.size()), fastest, nullptr, nullptr, &line);
            if (line > 16) f.rate = r, f.rateLineDb = line;
        }
    }
    double S = 0;
    const std::vector<cf> x(z.begin() + seg.a, z.begin() + seg.b);
    const auto m = (int64_t)x.size();
    f.seconds = (double)m / rate;
    if (m < 32) return !cancelled();

    // The envelope, without the noise.
    f.envKurt = kurtosis(x.data(), m, S);

    // The strongest line, and how much of the rest is in the envelope.
    {
        const int nf = std::clamp(nextPow2(m / 8), 64, 4096);
        const Psd q = spectrumOf(x.data(), m, std::min(nf, nextPow2(m)), rate);
        const int pk = (int)(std::max_element(q.p.begin(), q.p.end()) - q.p.begin());
        const double enbw = windowEnbw((int)WindowType::BlackmanHarris, q.n());
        double line = 0;
        for (int k = std::max(0, pk - 3); k <= std::min(q.n() - 1, pk + 3); ++k) line += q.p[(size_t)k] / enbw - density * q.bin;
        f.carrierFrac = std::clamp(line / S, 0.0, 1.0);
        const double side = 1 - f.carrierFrac;
        if (f.carrierFrac > 0.3 && side > 0.003) f.amShare = (f.envKurt - 1) * f.carrierFrac / (4 * side);
    }
    if (cancelled()) return false;

    // The phase in cycles, from the start.
    std::vector<double> cyc((size_t)m + 1, 0.0);
    std::vector<float> fi((size_t)m, 0.f), pw((size_t)m), dE((size_t)m, 0.f), dF((size_t)m, 0.f);
    for (int64_t k = 0; k < m; ++k) {
        pw[(size_t)k] = std::norm(x[(size_t)k]);
        if (k) fi[(size_t)k] = (float)(std::arg(x[(size_t)k] * std::conj(x[(size_t)k - 1])) / (2 * M_PI));
        cyc[(size_t)k + 1] = cyc[(size_t)k] + fi[(size_t)k];
    }
    findChirp(cyc, rate, f);

    // The symbol clock: the strongest line of three detectors. Each rate found is
    // tried, because the levels and phases say more than the height of the line.
    for (int64_t k = 1; k < m; ++k) {
        dE[(size_t)k] = std::abs(std::abs(x[(size_t)k]) - std::abs(x[(size_t)k - 1]));
        dF[(size_t)k] = std::abs(fi[(size_t)k] - fi[(size_t)k - 1]);
    }
    // FSK steps are easier to see in a frequency with less noise.
    std::vector<float> sf = fi, dS((size_t)m, 0.f);
    const int sm = std::max(1, (int)std::lround(0.6 * rate / f.bwHz));
    movingAverage(sf, sm);
    movingAverage(sf, sm);
    for (int64_t k = sm; k < m; ++k) dS[(size_t)k] = std::abs(sf[(size_t)k] - sf[(size_t)(k - sm)]);
    double bestEv = -1;
    for (const std::vector<float>* d : {&pw, &dE, &dF, &dS}) {
        double line = 0;
        const double lo = std::max(rate / 4000, 24 * rate / (double)m);
        if (lo > 0.4 * fastest) break;
        const double r = strongestLine(*d, rate, lo, fastest, nullptr, nullptr, &line);
        if (!(r > 0) || line < 14) continue;
        const SymbolLook L = lookAtSymbols(x, cyc, rate, r, fbw, noise);
        const double fsk = L.levels ? 1 - L.error : 0;
        const double psk = std::max({L.r[1] * (1 - L.r[0]), L.r[2] * (1 - L.r[1]), 0.8 * L.r[3] * (1 - L.r[2])});
        const double ev = identGrade(line, 12, 30) + 2 * std::max(fsk, psk);
        if (ev <= bestEv) continue;
        bestEv = ev;
        // In keying, the bursts are bits: too short for a clock of their own.
        if (!f.gated || (double)m * f.bwHz / rate > 200 || std::isnan(f.rate)) {
            f.rate = r;
            f.rateLineDb = line;
        }
        f.fskLevels = L.levels;
        f.fskSpacingHz = L.levels ? L.spacing : NAN;
        f.fskError = L.levels ? L.error : NAN;
        std::copy(std::begin(L.r), std::end(L.r), std::begin(f.pskR));
        f.symKurt = L.kurt;
        if (cancelled()) return false;
    }
    findPrefix(x, rate, f.bwHz, f);
    return !cancelled();
}

// --------------------------------------------------------------------------
// 2. The form
// --------------------------------------------------------------------------
IdentLevel identLevelOf(double s) { return s >= 0.75 ? IdentLevel::High : s >= 0.45 ? IdentLevel::Medium : IdentLevel::Low; }

void identifyForms(IdentRes& out) {
    const IdentFeatures& f = out.feat;
    out.forms.clear();
    out.notes.clear();
    auto g = identGrade;
    const double steady = g(f.envKurt, 1.3, 1.1);               // a constant envelope
    const double flat = g(f.envKurt, 1.18, 1.07);                 // and not that of PSK with narrow filters
    const double noisy = std::min(g(f.envKurt, 1.55, 1.8), g(f.envKurt, 2.7, 2.3));  // like noise
    const double clock = g(f.rateLineDb, 13, 21);
    const double snr = g(f.snrDb, -1, 9);
    const double tb = f.bwHz * (f.gated ? f.widthS : f.seconds);  // the time-bandwidth product of a burst
    const double alone = f.islands > 1 ? 0.5 : 1;                 // several signals together look like QAM, noise or speech
    const std::string rate = std::isfinite(f.rate) ? fmtSI(f.rate, "Bd", 4) : "";
    const std::string rateWhy = std::isfinite(f.rate) ? "a symbol clock at " + rate + ", " + num(f.rateLineDb, "%.0f dB") + " over the median" : "";
    const std::string envWhy = "the envelope is " + std::string(steady > 0.5 ? "constant" : noisy > 0.5 ? "like noise" : "not constant") +
                               " (kurtosis " + num(f.envKurt, "%.2f") + ")";
    auto add = [&](IdentForm form, double score, std::string text, std::vector<std::string> why) {
        if (!(score > 0.12)) return;
        out.forms.push_back({form, std::min(1.0, score), IdentLevel::Low, std::move(text), std::move(why)});
    };

    const double chirp = g(f.chirpFit, 0.5, 0.75) * g(f.envKurt, 1.6, 1.2);
    // The bandwidth that the symbol rate (and the levels) must give, as a ratio.
    const double perBaud = f.bwHz / f.rate;
    const double carson = f.fskLevels ? f.bwHz / (f.rate + (f.fskLevels - 1) * f.fskSpacingHz) : NAN;
    // Data does not repeat: a modulation that does is a test tone (whose frequency
    // is at its two ends most of the time, as 2-FSK is) or a fixed pattern.
    const double repeats = f.gated ? 0 : g(f.ofdmCorr, 0.9, 0.97);
    const double fsk = f.fskLevels ? (1 - 0.7 * repeats) * g(carson, 0.35, 0.55) * g(carson, 4, 2) * g(f.fskError, 0.5, 0.3) * flat * (0.4 + 0.6 * clock) * (1 - chirp) : 0;
    const double am = std::isfinite(f.amShare) ? g(f.carrierFrac, 0.3, 0.5) * g(f.amShare, 0.35, 0.65) * g(f.amShare, 2.5, 1.6) : 0;
    const double line = g(f.carrierFrac, 0.88, 0.96);

    // Keying and pulses: what the bursts show.
    double keyed = 0;
    if (f.gated) {
        const bool even = f.widthSpread < 0.12;
        const std::string duty = "on " + std::to_string(f.bursts) + " times, " + num(100 * f.duty, "%.3g %%") + " of the time";
        if (f.bursts >= 3 && std::isfinite(f.priS)) {
            const double regular = g(f.priSpread, 0.25, 0.05);
            // Pulses with data in them are bursts, not radar pulses.
            const double simple = std::max({g(tb, 60, 15), chirp, line, g(f.widthS / f.priS, 0.02, 0.005)});
            const double sc = g(f.widthSpread, 0.25, 0.08) * g(f.duty, 0.6, 0.4) * (0.45 + 0.55 * regular) * simple * (0.5 + 0.5 * snr);
            keyed = std::max(keyed, sc);
            std::string t = "Pulses, " + fmtSI(f.widthS, "s", 3) + " wide, " +
                            (regular > 0.5 ? "PRI " + fmtSI(f.priS, "s", 4) : "no fixed PRI");
            if (chirp > 0.5) t += ", with a chirp (" + fmtSI(f.chirpHzPerS * f.widthS, "Hz", 3) + (f.chirpDir < 0 ? " down)" : f.chirpDir > 0 ? " up)" : ")");
            std::vector<std::string> why = {duty, even ? "the pulses have the same width" : "the widths differ by " + num(100 * f.widthSpread, "%.0f %%")};
            why.push_back(regular > 0.5 ? "the time from pulse to pulse is regular" : "the time from pulse to pulse is not regular");
            add(IdentForm::Pulsed, sc, std::move(t), std::move(why));
        } else if (tb < 20 || chirp > 0.5) {
            const double sc = 0.5 * std::max(g(tb, 20, 8), chirp) * (0.5 + 0.5 * snr);
            keyed = std::max(keyed, sc);
            std::string t = "One pulse, " + fmtSI(f.widthS, "s", 3) + " wide";
            if (chirp > 0.5) t += ", with a chirp (" + fmtSI(f.chirpHzPerS * f.widthS, "Hz", 3) + ")";
            add(IdentForm::Pulsed, sc, std::move(t), {duty, "a region with more pulses tells more"});
        }
        if (f.bursts >= 6) {
            // The bits make different widths, each a whole number of symbols.
            const double sc = g(f.widthSpread, 0.03, 0.15) * g(f.duty, 0.08, 0.2) * g(tb, 120, 30) * g(f.envKurt, 1.6, 1.3) * (0.5 + 0.5 * clock) * (0.5 + 0.5 * snr);
            keyed = std::max(keyed, sc);
            add(IdentForm::OOK, sc, "On-off keying (OOK/ASK)" + (clock > 0.3 ? ", " + rate : std::string()),
                {duty, "the widths differ, as with data", clock > 0.3 ? "the edges have " + rateWhy : "no clock found in the edges"});
        }
        if (keyed < 0.5) out.notes.push_back("The signal has bursts. The form is that of the longest one.");
    }
    const double free = 1 - 0.9 * std::max(0.0, std::min(1.0, 1.4 * keyed));  // for the forms of a signal that is on

    add(IdentForm::Carrier, line * (1 - am) * steady * free * (0.5 + 0.5 * snr), "Carrier without modulation (CW)",
        {num(100 * f.carrierFrac, "%.0f %%") + " of the power is in one line", envWhy});
    add(IdentForm::AM, am * free * (0.4 + 0.6 * snr), "AM, " + fmtSI(f.bwHz, "Hz", 3) + " wide",
        {"a carrier with " + num(100 * f.carrierFrac, "%.0f %%") + " of the power", "the sidebands change the envelope, not the frequency"});
    add(IdentForm::Chirp, chirp * free * (0.5 + 0.5 * snr),
        std::string("Chirp (frequency sweep), ") + fmtSI(f.chirpHzPerS, "Hz/s", 3) + (f.chirpDir > 0 ? " up" : f.chirpDir < 0 ? " down" : " up and down"),
        {num(100 * f.chirpFit, "%.0f %%") + " of the time the frequency has the same slope", envWhy});
    if (f.fskLevels) {
        const std::string h = num(f.fskSpacingHz / f.rate, "%.2g");
        add(f.fskLevels == 4 ? IdentForm::FSK4 : IdentForm::FSK2, fsk * free * (0.4 + 0.6 * snr),
            std::to_string(f.fskLevels) + "-FSK, " + rate + ", " + fmtSI(f.fskSpacingHz, "Hz", 3) + " between the levels",
            {std::to_string(f.fskLevels) + " frequency levels (spacing / rate = " + h + ")", rateWhy, envWhy});
    }
    // The phases: each fits only when the smaller number of phases does not.
    const double* r = f.pskR;
    const double phaseBase = clock * (1 - fsk) * (1 - am) * (1 - line) * (1 - chirp) * g(r[0], 0.75, 0.45) * g(perBaud, 0.6, 0.85) * g(perBaud, 30, 12) *
                             (1 - g(f.envKurt, 1.07, 1.03) * g(perBaud, 2.5, 1.8)) * free * (0.5 + 0.5 * snr);
    const double oneAmp = g(f.symKurt, 1.27, 1.14);
    const double two = g(r[1], 0.35, 0.65), quad = g(r[2], 0.3, 0.6), eight = g(r[3], 0.12, 0.35);
    auto fit = [&](int q) { return "the phase steps fit " + std::to_string(1 << q) + " phases (" + num(r[q], "%.2f") + " of 1)"; };
    add(IdentForm::BPSK, phaseBase * two, "BPSK, " + rate, {fit(1), rateWhy});
    add(IdentForm::QPSK, phaseBase * quad * (1 - two) * oneAmp, "QPSK (or pi/4-DQPSK), " + rate, {fit(2), "one amplitude at the symbols", rateWhy});
    add(IdentForm::PSK8, phaseBase * eight * (1 - quad) * (1 - two) * oneAmp, "8-PSK, " + rate, {fit(3), "one amplitude at the symbols", rateWhy});
    // QAM: a clock, amplitudes at the symbols, and (little) 4-fold symmetry.
    add(IdentForm::QAM, phaseBase * (1 - two) * (1 - oneAmp) * g(f.envKurt, 1.1, 1.22) * g(f.symKurt, 1.9, 1.5) * (0.6 + 0.4 * g(r[2], 0.05, 0.15)) * 0.8 * alone,
        "QAM or APSK, " + rate, {"more than one amplitude at the symbols (kurtosis " + num(f.symKurt, "%.2f") + ")", rateWhy});

    const double rest = (1 - fsk) * (1 - am) * (1 - line) * (1 - chirp) * free;
    const double phase = phaseBase * std::max({two, quad * oneAmp, eight * oneAmp});
    const double prefix = g(f.ofdmSigma, 6, 9) * g(f.ofdmCorr, 0.01, 0.03);
    add(IdentForm::OFDM, noisy * prefix * rest * (1 - phase) * (0.5 + 0.5 * snr),
        "OFDM, subcarriers " + fmtSI(1 / f.ofdmUsefulS, "Hz", 4) + " apart",
        {"parts repeat after " + fmtSI(f.ofdmUsefulS, "s", 4) + ", as a cyclic prefix does", envWhy});
    // Speech: loud and silent, also within its syllables. It can count as bursts.
    const bool voiceBw = f.bwHz > 1200 && f.bwHz < 4500;
    add(IdentForm::SSB, voiceBw ? 0.65 * alone * g(f.allKurt, 2.0, 2.8) * rest * (1 - phase) * (1 - 0.7 * clock) * snr : 0, "SSB voice, " + fmtSI(f.bwHz, "Hz", 3) + " wide",
        {"the width of a voice channel, without a carrier", "the level changes a lot, as with speech (kurtosis " + num(f.allKurt, "%.2f") + ")"});
    add(IdentForm::NoiseLike, 0.7 * alone * noisy * (1 - prefix) * rest * (1 - phase) * (1 - 0.6 * clock) * snr,
        "Like noise, " + fmtSI(f.bwHz, "Hz", 3) + " wide (spread spectrum, OFDM or many signals)", {envWhy, "no clock, levels or repeats found"});
    // FM: what a constant envelope is when nothing else fits it.
    add(IdentForm::FM, 0.85 * steady * rest * (1 - phase) * (1 - 0.5 * (1 - repeats) * g(f.rateLineDb, 20, 35) * g(perBaud, 8, 4)) * snr * g(f.bwHz * f.seconds, 10, 60),
        "FM (analog), " + fmtSI(f.bwHz, "Hz", 3) + " wide", {envWhy, repeats > 0.5 ? "the modulation repeats, as with a test tone" : "the frequency moves without levels"});

    std::stable_sort(out.forms.begin(), out.forms.end(), [](const IdentGuess& a, const IdentGuess& b) { return a.score > b.score; });
    if (out.forms.size() > 4) out.forms.resize(4);
    for (size_t i = 0; i < out.forms.size(); ++i) {
        IdentGuess& q = out.forms[i];
        q.level = identLevelOf(q.score);
        // Two that fit about as well: neither is sure.
        const double other = i ? out.forms[0].score : out.forms.size() > 1 ? out.forms[1].score : 0;
        if (q.level == IdentLevel::High && other > q.score - 0.25) q.level = IdentLevel::Medium;
    }
    if (f.snrDb < 8) out.notes.push_back("The SNR is low (" + num(f.snrDb, "%.0f dB") + "): a weak signal can look like another form.");
    const bool lines = !out.forms.empty() && (out.forms[0].form == IdentForm::FSK2 || out.forms[0].form == IdentForm::FSK4 ||
                                              out.forms[0].form == IdentForm::AM || out.forms[0].form == IdentForm::FM);
    if (f.islands > 1 && !lines)
        out.notes.push_back("There can be more than one signal in the band. Find them on the Detection tab, and identify one.");
    if (f.seconds * f.bwHz < 200 && !f.gated) out.notes.push_back("The region is short for this bandwidth. A longer one tells more.");
}

bool identifySignal(const std::vector<cf>& y, const IdentInput& in, IdentRes& out, std::string& err, const CancelFn& cancelled) {
    if (!identifyMeasure(y, in, out, err, cancelled)) return false;
    if (!err.empty()) return true;
    identifyForms(out);
    identifyKnown(out, in.haveCenter);
    return !cancelled();
}

// --------------------------------------------------------------------------
// Names
// --------------------------------------------------------------------------
const char* identFormName(IdentForm f) {
    static const char* n[] = {"Carrier", "AM", "FM", "OOK", "2-FSK", "4-FSK", "BPSK", "QPSK", "8-PSK", "QAM", "OFDM", "Like noise", "SSB", "Chirp", "Pulses"};
    return (int)f >= 0 && (int)f < (int)IdentForm::Count ? n[(int)f] : "";
}
const char* identFormKey(IdentForm f) {
    static const char* n[] = {"carrier", "am", "fm", "ook", "fsk2", "fsk4", "bpsk", "qpsk", "psk8", "qam", "ofdm", "noise", "ssb", "chirp", "pulses"};
    return (int)f >= 0 && (int)f < (int)IdentForm::Count ? n[(int)f] : "";
}
const char* identLevelName(IdentLevel l) {
    static const char* n[] = {"low", "medium", "high"};
    return n[std::clamp((int)l, 0, 2)];
}
std::vector<std::pair<const char*, double>> identValues(const IdentFeatures& f) {
    return {{"center_hz", f.centerHz}, {"bandwidth_hz", f.bwHz}, {"snr_db", f.snrDb}, {"measured_s", f.seconds},
            {"carrier_fraction", f.carrierFrac}, {"am_share", f.amShare}, {"envelope_kurtosis", f.envKurt}, {"region_kurtosis", f.allKurt},
            {"bursts", (double)f.bursts}, {"duty", f.duty}, {"width_s", f.widthS}, {"width_spread", f.widthSpread},
            {"pri_s", f.priS}, {"pri_spread", f.priSpread}, {"symbol_rate_hz", f.rate}, {"symbol_line_db", f.rateLineDb},
            {"fsk_levels", (double)f.fskLevels}, {"fsk_spacing_hz", f.fskSpacingHz}, {"fsk_error", f.fskError},
            {"phase_fit_1", f.pskR[0]}, {"phase_fit_2", f.pskR[1]}, {"phase_fit_4", f.pskR[2]}, {"phase_fit_8", f.pskR[3]},
            {"symbol_kurtosis", f.symKurt}, {"chirp_hz_per_s", f.chirpHzPerS}, {"chirp_fit", f.chirpFit},
            {"repeat_s", f.ofdmUsefulS}, {"repeat_correlation", f.ofdmCorr}, {"repeat_sigma", f.ofdmSigma},
            {"bands", (double)f.islands}};
}
