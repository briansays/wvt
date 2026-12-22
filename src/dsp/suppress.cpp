#include "dsp/suppress.h"

#include <algorithm>
#include <cmath>

#include "dsp/dsp.h"

namespace {

int pow2Size(int n) {
    int p = 64;
    while (p < n && p < (1 << 16)) p <<= 1;
    return p;
}

int64_t floorDiv(int64_t a, int64_t b) { return a >= 0 ? a / b : -((-a + b - 1) / b); }

// 1 in [a, b], a raised-cosine taper to 0 over `ramp` on each side, then 0.
double taper(double x, double a, double b, double ramp) {
    const double d = x < a ? a - x : (x > b ? x - b : 0.0);
    if (d <= 0) return 1;
    if (d >= ramp) return 0;
    return 0.5 * (1 + std::cos(M_PI * d / ramp));
}

// The value at fraction q of v (v is reordered).
double percentileInPlace(std::vector<double>& v, double q) {
    if (v.empty()) return 0;
    const size_t k = std::min(v.size() - 1, (size_t)std::llround(q * (double)(v.size() - 1)));
    std::nth_element(v.begin(), v.begin() + (ptrdiff_t)k, v.end());
    return v[k];
}

// A deterministic generator for the noise fill: the same frame gets the same
// noise whichever block it is read in.
struct SplitMix {
    uint64_t s;
    uint64_t next() {
        uint64_t z = (s += 0x9E3779B97F4A7C15ull);
        z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ull;
        z = (z ^ (z >> 27)) * 0x94D049BB133111EBull;
        return z ^ (z >> 31);
    }
    double uniform() { return ((double)(next() >> 11) + 0.5) * (1.0 / 9007199254740992.0); }  // (0, 1)
};

}  // namespace

// --------------------------------------------------------------------------
// Rules and boxes
// --------------------------------------------------------------------------
bool suppressMatch(const Detection& d, const SuppressRules& r, double sk) {
    return r.freq.has(d.fCenter) && r.bw.has(d.bw()) && r.dur.has(d.duration()) && r.power.has(d.powerDb) &&
           r.snr.has(d.snrDb) && r.time.has(d.t0) && (!r.sk.on || (std::isfinite(sk) && r.sk.has(sk)));
}

const char* suppressMethodName(SuppressMethod m) {
    switch (m) {
        case SuppressMethod::Fixed: return "fixed";
        case SuppressMethod::Adaptive: return "adaptive";
        case SuppressMethod::Cancel: return "cancel";
        default: return "?";
    }
}

void suppressRulesFrom(const Detection& d, const SuppressFill& f, SuppressRules& r, double sk) {
    const double k = std::max(0.0, f.pct) / 100, db = std::max(0.0, f.db);
    auto rel = [&](SuppressRange& g, double v) { g = {true, v - std::fabs(v) * k, v + std::fabs(v) * k}; };
    auto abs = [&](SuppressRange& g, double v) { g = {true, v - db, v + db}; };
    if (f.freq) rel(r.freq, d.fCenter);
    if (f.bw) rel(r.bw, d.bw());
    if (f.dur) rel(r.dur, d.duration());
    if (f.time) rel(r.time, d.t0);
    if (f.power) abs(r.power, d.powerDb);
    if (f.snr) abs(r.snr, d.snrDb);
    if (f.sk && std::isfinite(sk)) r.sk = {true, sk - std::max(0.0, f.skTol), sk + std::max(0.0, f.skTol)};
}

std::vector<SuppressBox> suppressBoxes(const std::vector<Detection>& sig, const SuppressRules& r,
                                       const std::vector<std::shared_ptr<const SuppressShape>>& shapes) {
    std::vector<SuppressBox> out;
    for (size_t i = 0; i < sig.size(); ++i) {
        const Detection& d = sig[i];
        const double sk = i < shapes.size() && shapes[i] ? shapes[i]->sk : NAN;
        if (suppressMatch(d, r, sk)) out.push_back({d.t0, d.t1, d.fLo, d.fHi, i < shapes.size() ? shapes[i] : nullptr});
    }
    return out;
}

namespace {
// The weights of a shape: its cells grown by gr rows and gk bins, then a
// raised-cosine taper over rr rows and rk bins (by the larger of the two
// normalized distances), on a grid padded by gr + rr and gk + rk.
SuppressMask::Soft softShape(const SuppressShape& s, int gr, int gk, int rr, int rk) {
    SuppressMask::Soft o;
    const int pr = gr + rr, pk = gk + rk;
    o.rows = s.rows + 2 * pr;
    o.bins = s.bins + 2 * pk;
    o.dt = s.dt;
    o.df = s.df;
    o.t0 = s.t0 + (0.5 - pr) * s.dt;
    o.f0 = s.f0 + (0.5 - pk) * s.df;
    auto on = [&](int r, int k) {
        r -= pr;
        k -= pk;
        return r >= 0 && r < s.rows && k >= 0 && k < s.bins && s.on[(size_t)r * s.bins + k];
    };
    // Grow (a max filter), then the taper: for each cell, the nearest grown cell.
    std::vector<uint8_t> g((size_t)o.rows * o.bins, 0);
    for (int r = 0; r < o.rows; ++r)
        for (int k = 0; k < o.bins; ++k) {
            if (!on(r, k)) continue;
            for (int a = std::max(0, r - gr); a <= std::min(o.rows - 1, r + gr); ++a)
                for (int b = std::max(0, k - gk); b <= std::min(o.bins - 1, k + gk); ++b) g[(size_t)a * o.bins + b] = 1;
        }
    o.w.assign(g.size(), 0.f);
    for (int r = 0; r < o.rows; ++r)
        for (int k = 0; k < o.bins; ++k) {
            if (g[(size_t)r * o.bins + k]) {
                o.w[(size_t)r * o.bins + k] = 1;
                continue;
            }
            double best = 1;
            for (int a = std::max(0, r - rr); a <= std::min(o.rows - 1, r + rr); ++a)
                for (int b = std::max(0, k - rk); b <= std::min(o.bins - 1, k + rk); ++b)
                    if (g[(size_t)a * o.bins + b])
                        best = std::min(best, std::max((double)std::abs(a - r) / (rr + 1), (double)std::abs(b - k) / (rk + 1)));
            if (best < 1) o.w[(size_t)r * o.bins + k] = (float)(0.5 * (1 + std::cos(M_PI * best)));
        }
    return o;
}
}  // namespace

double SuppressMask::Soft::at(double t, double f) const {
    const double x = (t - t0) / dt, y = (f - f0) / df;
    if (x < -1 || y < -1 || x > rows || y > bins) return 0;
    const int r = (int)std::floor(x), k = (int)std::floor(y);
    const double fx = x - r, fy = y - k;
    auto v = [&](int a, int b) { return a < 0 || b < 0 || a >= rows || b >= bins ? 0.0 : (double)w[(size_t)a * bins + b]; };
    return (1 - fx) * ((1 - fy) * v(r, k) + fy * v(r, k + 1)) + fx * ((1 - fy) * v(r + 1, k) + fy * v(r + 1, k + 1));
}

int suppressAutoNfft(const SuppressBox& b, double fs) {
    const double d = std::fabs(b.t1 - b.t0), w = std::fabs(b.fHi - b.fLo);
    if (!(fs > 0) || !(d > 0) || !(w > 0)) return 1024;
    const double n = fs * std::sqrt(d / w);
    const int e = std::clamp((int)std::lround(std::log2(std::max(n, 1.0))), 6, 16);
    return 1 << e;
}

SuppressMask suppressMask(const std::vector<SuppressBox>& boxes, const SuppressParams& p, double fs) {
    SuppressMask m;
    m.depth = p.attenuationDb >= kSuppressFullDb ? 1.0 : 1.0 - std::pow(10.0, -std::max(0.0, p.attenuationDb) / 20);
    const double mt = std::max(0.0, p.marginS), mf = std::max(0.0, p.marginHz);
    for (const SuppressBox& b : boxes) {
        const int n = p.nfft > 0 ? pow2Size(p.nfft) : suppressAutoNfft(b, fs);
        const double rampS = p.rampS > 0 ? p.rampS : (fs > 0 ? n / fs : 0);
        const double rampHz = p.rampHz > 0 ? p.rampHz : (fs > 0 ? 2 * fs / n : 0);
        m.rampS = std::max(m.rampS, rampS);
        m.rampHz = std::max(m.rampHz, rampHz);
        const SuppressShape* sh = p.shaped && b.shape && b.shape->dt > 0 && b.shape->df > 0 && b.shape->rows > 0 &&
                                          b.shape->bins > 0 && b.shape->on.size() == (size_t)b.shape->rows * b.shape->bins
                                      ? b.shape.get()
                                      : nullptr;
        if (!sh) {
            m.boxes.push_back({std::min(b.t0, b.t1) - mt, std::max(b.t0, b.t1) + mt, std::min(b.fLo, b.fHi) - mf,
                               std::max(b.fLo, b.fHi) + mf, -1, rampS, rampHz, n});
            continue;
        }
        // Grown by one cell (the edges under the threshold) and the margin; the ramp in cells.
        const int gr = 1 + (int)std::lround(mt / sh->dt), gk = 1 + (int)std::lround(mf / sh->df);
        const int rr = std::max(1, (int)std::ceil(rampS / sh->dt)), rk = std::max(1, (int)std::ceil(rampHz / sh->df));
        if ((int64_t)(sh->rows + 2 * (gr + rr)) * (sh->bins + 2 * (gk + rk)) > (16 << 20)) {  // too large: the box
            m.boxes.push_back({std::min(b.t0, b.t1) - mt, std::max(b.t0, b.t1) + mt, std::min(b.fLo, b.fHi) - mf,
                               std::max(b.fLo, b.fHi) + mf, -1, rampS, rampHz, n});
            continue;
        }
        m.soft.push_back(softShape(*sh, gr, gk, rr, rk));
        const SuppressMask::Soft& o = m.soft.back();
        m.boxes.push_back({o.t0 - o.dt, o.t0 + o.rows * o.dt, o.f0 - o.df, o.f0 + o.bins * o.df, (int)m.soft.size() - 1,
                           rampS, rampHz, n});
    }
    std::sort(m.boxes.begin(), m.boxes.end(), [](const SuppressMask::B& a, const SuppressMask::B& b) { return a.t0 < b.t0; });
    return m;
}

double SuppressMask::reduction(const B& b, double t, double f) const {
    if (b.shape >= 0) return depth * soft[(size_t)b.shape].at(t, f);
    const double wt = taper(t, b.t0, b.t1, b.rampS);
    if (wt <= 0) return 0;
    return depth * wt * taper(f, b.f0, b.f1, b.rampHz);
}

double SuppressMask::gain(double t, double f) const {
    double r = 0;
    for (const B& b : boxes) r = std::max(r, reduction(b, t, f));
    return 1 - r;
}

// --------------------------------------------------------------------------
// The suppressed samples
// --------------------------------------------------------------------------
bool suppressGapBox(const SuppressBox& b, const SuppressParams& p, double fs, int64_t& g0, int64_t& g1) {
    if (!p.interpolate || !(fs > 0) || p.attenuationDb <= 0) return false;
    if (b.fHi - b.fLo + 2 * p.marginHz < 0.5 * fs) return false;
    g0 = (int64_t)std::floor((b.t0 - p.marginS) * fs);
    g1 = (int64_t)std::ceil((b.t1 + p.marginS) * fs);
    return g1 > g0 && g1 - g0 <= kSuppressMaxGap;
}

Suppressor::Suppressor(const Source& src, const std::vector<SuppressBox>& all, const SuppressParams& p,
                       const CancelFn& cancelled)
    : src_(src), p_(p) {
    // The boxes to interpolate apart; the others by STFT size: one pass for each
    // size, from the smallest.
    std::vector<SuppressBox> boxes;
    for (const SuppressBox& b : all) {
        int64_t g0 = 0, g1 = 0;
        if (suppressGapBox(b, p, src.fs, g0, g1)) gaps_.push_back({g0, g1});
        else boxes.push_back(b);
    }
    std::sort(gaps_.begin(), gaps_.end());
    std::vector<std::pair<int, std::vector<SuppressBox>>> groups;
    for (const SuppressBox& b : boxes) {
        const int n = p.nfft > 0 ? pow2Size(p.nfft) : suppressAutoNfft(b, src.fs);
        auto it = std::find_if(groups.begin(), groups.end(), [&](const auto& g) { return g.first == n; });
        if (it == groups.end()) groups.push_back({n, {b}});
        else it->second.push_back(b);
    }
    std::sort(groups.begin(), groups.end(), [](const auto& a, const auto& b) { return a.first < b.first; });
    for (auto& [n, bs] : groups) {
        Stage st;
        st.n = n;
        SuppressParams q = p;
        q.nfft = n;
        st.mask = suppressMask(bs, q, src.fs);
        // Periodic Hann: at a hop of n / 4, the squares of the windows add up to 1.5
        // at every sample, so analysis and synthesis with it give the samples back.
        st.w.resize((size_t)n);
        for (int i = 0; i < n; ++i) st.w[(size_t)i] = (float)(0.5 - 0.5 * std::cos(2 * M_PI * i / n));
        n_ = std::max(n_, n);
        stages_.push_back(std::move(st));
    }
    if (n_ == 0) n_ = p.nfft > 0 ? pow2Size(p.nfft) : 1024;
    if (p.method == (int)SuppressMethod::Cancel && src_.file && src_.fs > 0 && p.attenuationDb > 0)
        fitTones(boxes, cancelled);
}

// --------------------------------------------------------------------------
// Cancel: a tone or a chirp fitted to each box, block by block
// --------------------------------------------------------------------------
namespace {
// A block of samples with its Hann window h and the times u (s) from its center.
struct ToneBlock {
    const std::vector<cf>& x;
    const std::vector<double>& h;
    double fs;
    // sum h x e^(-i 2 pi (f u + k u^2 / 2))
    std::complex<double> dtft(double f, double k) const {
        const int L = (int)x.size();
        std::complex<double> acc = 0;
        for (int j = 0; j < L; ++j) {
            const double u = (j - L / 2) / fs;
            acc += h[(size_t)j] * std::complex<double>(x[(size_t)j]) * std::polar(1.0, -2 * M_PI * (f * u + 0.5 * k * u * u));
        }
        return acc;
    }
    // The peak of |dtft| near f: parabolas on log |dtft|^2 at steps that shrink.
    double refine(double f, double k, double step) const {
        for (int it = 0; it < 4; ++it, step *= 0.25) {
            const double a = std::log(std::norm(dtft(f - step, k)) + 1e-300), b = std::log(std::norm(dtft(f, k)) + 1e-300),
                         c = std::log(std::norm(dtft(f + step, k)) + 1e-300);
            const double den = a - 2 * b + c;
            const double d = den < 0 ? std::clamp(0.5 * (a - c) / den, -1.0, 1.0) : (c > a ? 1.0 : (a > c ? -1.0 : 0.0));
            f += d * step;
        }
        return f;
    }
};
}  // namespace

void Suppressor::fitTones(const std::vector<SuppressBox>& boxes, const CancelFn& cancelled) {
    const double fs = src_.fs, fc = src_.fc;
    constexpr double kTonalRatio = 16;  // a block's peak over its noise floor (12 dB): a tone is there
    for (const SuppressBox& b : boxes) {
        if (cancelled && cancelled()) return;
        // One window as long, in proportion, as the box (suppressAutoNfft), at least 256 points
        // for the frequency, at a hop of half a window.
        const int L = std::max(256, suppressAutoNfft(b, fs)), hop = L / 2, P = 4 * L;
        const int64_t sA = (int64_t)std::llround((b.t0 - p_.marginS) * fs), sB = (int64_t)std::llround((b.t1 + p_.marginS) * fs);
        const double lo = b.fLo - p_.marginHz - fc, hi = b.fHi + p_.marginHz - fc;
        const int nb = (int)((sB - sA + hop - 1) / hop) + 1;
        // With its shape, only the cells of the signal near the block (grown by one cell and the
        // margin): a stronger signal that crosses the box is not the tone to subtract.
        const SuppressShape* sh = p_.shaped && b.shape && b.shape->dt > 0 && b.shape->df > 0 ? b.shape.get() : nullptr;
        auto shapeBins = [&](double t0, double t1, std::vector<char>& on) {
            const double gt = p_.marginS / sh->dt + 1, gf = p_.marginHz / sh->df + 1;
            const int ra = (int)std::clamp(std::floor((t0 - sh->t0) / sh->dt - gt), 0.0, (double)sh->rows);
            const int rb = (int)std::clamp(std::ceil((t1 - sh->t0) / sh->dt + gt), 0.0, (double)sh->rows);
            const int gk = (int)std::ceil(std::min(gf, (double)sh->bins));
            on.assign((size_t)sh->bins + 2 * (size_t)gk, 0);  // from bin -gk
            for (int r = ra; r < rb; ++r)
                for (int k = 0; k < sh->bins; ++k)
                    if (sh->on[(size_t)r * sh->bins + k]) std::fill_n(on.begin() + k, 2 * gk + 1, char(1));
            return gk;
        };
        std::vector<double> h((size_t)L);
        double hs = 0;
        for (int j = 0; j < L; ++j) hs += h[(size_t)j] = 0.5 - 0.5 * std::cos(2 * M_PI * j / L);
        std::vector<SuppressTone> bt((size_t)nb);
        std::vector<char> tonal((size_t)nb, 0);
        std::atomic<bool> ab{false};
        auto fft = getFFT(P);
        // Pass 1: each block's frequency (a tone, k = 0) from the peak in the band of a
        // 4x zero-padded FFT, then refined on the block's DTFT.
        parallelFor(nb, [&](int i0, int i1) {
            std::vector<cf> x((size_t)L), Z((size_t)P);
            std::vector<double> pw((size_t)P);
            std::vector<char> bins;
            for (int i = i0; i < i1; ++i) {
                if (cancelled && cancelled()) {
                    ab = true;
                    return;
                }
                SuppressTone& t = bt[(size_t)i];
                t.c = sA + (int64_t)i * hop;
                t.L = L;
                src_.file->read(src_.fp, t.c - L / 2, L, x.data());
                std::fill(Z.begin(), Z.end(), cf(0, 0));
                for (int j = 0; j < L; ++j) Z[(size_t)j] = x[(size_t)j] * (float)h[(size_t)j];
                fft->forward(Z.data());
                for (int j = 0; j < P; ++j) pw[(size_t)j] = std::norm(Z[(size_t)j]);
                const int gk = sh ? shapeBins((double)(t.c - L / 2) / fs, (double)(t.c + L / 2) / fs, bins) : 0;
                int best = -1;
                for (int j = 0; j < P; ++j) {
                    const double f = (j < P / 2 ? j : j - P) * fs / P;
                    if (f < lo || f > hi || (best >= 0 && pw[(size_t)j] <= pw[(size_t)best])) continue;
                    if (sh) {
                        const int k = (int)std::floor((fc + f - sh->f0) / sh->df) + gk;
                        if (k < 0 || k >= (int)bins.size() || !bins[(size_t)k]) continue;
                    }
                    best = j;
                }
                if (best < 0) continue;
                // The slope of a stronger signal next to the shape: not a peak of this one.
                if (sh && (pw[(size_t)((best + 1) % P)] > pw[(size_t)best] || pw[(size_t)((best + P - 1) % P)] > pw[(size_t)best])) continue;
                const double peak = pw[(size_t)best];
                std::vector<double> q = pw;
                const double floorP = percentileInPlace(q, 0.2) / 0.22314355;
                if (!(peak > kTonalRatio * floorP)) continue;
                // The block's samples start at c - L/2, the DTFT's times at c: the phase of
                // the FFT does not matter for the peak.
                const double f0 = (best < P / 2 ? best : best - P) * fs / P;
                const ToneBlock tb{x, h, fs};
                t.f = tb.refine(f0, 0, 0.5 * fs / P);
                tonal[(size_t)i] = 1;
            }
        });
        if (ab) return;
        // Pass 2: the chirp rate from the neighbours' frequencies, then the frequency again
        // and the amplitude (least squares, weighted by the window).
        const double dt = hop / fs;
        parallelFor(nb, [&](int i0, int i1) {
            std::vector<cf> x((size_t)L);
            for (int i = i0; i < i1; ++i) {
                if (!tonal[(size_t)i]) continue;
                if (cancelled && cancelled()) {
                    ab = true;
                    return;
                }
                SuppressTone& t = bt[(size_t)i];
                const bool pv = i > 0 && tonal[(size_t)i - 1], nx = i + 1 < nb && tonal[(size_t)i + 1];
                if (pv && nx) t.k = (bt[(size_t)i + 1].f - bt[(size_t)i - 1].f) / (2 * dt);
                else if (pv) t.k = (t.f - bt[(size_t)i - 1].f) / dt;
                else if (nx) t.k = (bt[(size_t)i + 1].f - t.f) / dt;
                src_.file->read(src_.fp, t.c - L / 2, L, x.data());
                const ToneBlock tb{x, h, fs};
                if (t.k != 0) t.f = tb.refine(t.f, t.k, 0.25 * fs / L);
                const std::complex<double> a = tb.dtft(t.f, t.k) / hs;
                t.re = a.real();
                t.im = a.imag();
            }
        });
        if (ab) return;
        bool any = false;
        for (int i = 0; i < nb; ++i)
            if (tonal[(size_t)i]) {
                tones_.push_back(bt[(size_t)i]);
                any = true;
            }
        if (any) toneSpans_.push_back({sA - L / 2, sA + (int64_t)(nb - 1) * hop + L / 2});
        toneL_ = std::max(toneL_, L);
    }
    std::sort(tones_.begin(), tones_.end(), [](const SuppressTone& a, const SuppressTone& b) { return a.c < b.c; });
    std::sort(toneSpans_.begin(), toneSpans_.end());
}

// --------------------------------------------------------------------------
// Interpolate: AR models of the samples on each side of a gap
// --------------------------------------------------------------------------
namespace {
using cd = std::complex<double>;

// Burg's method on x: a[0] = 1, ..., a[p] (x[n] + sum a[i] x[n - i] is the
// prediction error), and the error's power.
void burg(const std::vector<cd>& x, int p, std::vector<cd>& a, double& err) {
    const int n = (int)x.size();
    std::vector<cd> f(x), b(x);
    a.assign(1, cd(1, 0));
    err = 0;
    for (const cd& v : x) err += std::norm(v);
    err /= std::max(1, n);
    for (int m = 1; m <= p && m < n; ++m) {
        cd num = 0;
        double den = 0;
        for (int i = m; i < n; ++i) {
            num += f[(size_t)i] * std::conj(b[(size_t)i - 1]);
            den += std::norm(f[(size_t)i]) + std::norm(b[(size_t)i - 1]);
        }
        if (!(den > 0)) break;
        const cd k = -2.0 * num / den;
        std::vector<cd> na(a);
        na.push_back(0);
        for (int i = 1; i <= m; ++i) na[(size_t)i] += k * std::conj(a.size() > (size_t)(m - i) ? a[(size_t)(m - i)] : cd(0));
        a.swap(na);
        for (int i = n - 1; i >= m; --i) {
            const cd fi = f[(size_t)i], bi = b[(size_t)i - 1];
            f[(size_t)i] = fi + k * bi;
            b[(size_t)i] = bi + std::conj(k) * fi;
        }
        err *= 1 - std::norm(k);
    }
}

// G samples after ctx (the last sample is the nearest): det, the prediction
// from ctx with no error; rnd, the model driven by noise of the error's power
// from rest.
void arExtend(const std::vector<cd>& ctx, const std::vector<cd>& a, double err, int G, uint64_t seed, std::vector<cd>& det,
              std::vector<cd>& rnd) {
    const int p = (int)a.size() - 1, C = (int)ctx.size();
    std::vector<cd> h(ctx);
    det.assign((size_t)G, 0);
    rnd.assign((size_t)G, 0);
    SplitMix rng{seed};
    const double sd = std::sqrt(std::max(0.0, err) / 2);
    for (int j = 0; j < G; ++j) {
        cd v = 0, w = 0;
        for (int i = 1; i <= p; ++i) {
            const int at = C + j - i;
            if (at >= 0) v -= a[(size_t)i] * h[(size_t)at];
            if (j - i >= 0) w -= a[(size_t)i] * rnd[(size_t)(j - i)];
        }
        // Box-Muller: a complex Gaussian with E|e|^2 = err.
        const double u1 = rng.uniform(), u2 = rng.uniform(), m = sd * std::sqrt(-2 * std::log(u1));
        w += cd(m * std::cos(2 * M_PI * u2), m * std::sin(2 * M_PI * u2));
        h.push_back(v);
        det[(size_t)j] = v;
        rnd[(size_t)j] = w;
    }
}
}  // namespace

void Suppressor::fillGaps(int64_t s0, int64_t n, cf* y) const {
    for (const auto& [g0, g1] : gaps_) {
        if (g0 >= s0 + n) break;
        if (g1 <= s0) continue;
        const int G = (int)(g1 - g0), p = kSuppressGapOrder;
        const int C = (int)std::clamp<int64_t>(2 * (int64_t)G, 16 * p, 65536);
        std::vector<cf> raw((size_t)C);
        std::vector<cd> left((size_t)C), right((size_t)C);
        src_.file->read(src_.fp, g0 - C, C, raw.data());
        for (int i = 0; i < C; ++i) left[(size_t)i] = cd(raw[(size_t)i]);
        src_.file->read(src_.fp, g1, C, raw.data());
        for (int i = 0; i < C; ++i) right[(size_t)i] = cd(raw[(size_t)(C - 1 - i)]);  // reversed: the nearest last
        std::vector<cd> aF, aB, dF, rF, dB, rB;
        double eF = 0, eB = 0;
        burg(left, p, aF, eF);
        burg(right, p, aB, eB);
        arExtend(left, aF, eF, G, (uint64_t)g0 * 0x9E3779B97F4A7C15ull ^ 0xF0Dull, dF, rF);
        arExtend(right, aB, eB, G, (uint64_t)g1 * 0xC2B2AE3D27D4EB4Full ^ 0xBAC0ull, dB, rB);
        // Cross-fade: the forward prediction from 1 to 0 over the gap. The noise of the two
        // sides is independent, so its weights keep the power: w / sqrt(w^2 + (1 - w)^2).
        for (int j = 0; j < G; ++j) {
            const int64_t s = g0 + j;
            if (s < s0 || s >= s0 + n) continue;
            const double w = 0.5 + 0.5 * std::cos(M_PI * (j + 0.5) / G), v = 1 - w;
            const double nn = 1 / std::sqrt(w * w + v * v);
            const cd val = w * dF[(size_t)j] + v * dB[(size_t)(G - 1 - j)] + nn * (w * rF[(size_t)j] + v * rB[(size_t)(G - 1 - j)]);
            y[s - s0] = cf((float)val.real(), (float)val.imag());
        }
    }
}

void Suppressor::subtractTones(int64_t s0, int64_t n, cf* y) const {
    if (tones_.empty()) return;
    const double fs = src_.fs;
    // The blocks that reach [s0, s0 + n): c within L/2 of it.
    auto it = std::lower_bound(tones_.begin(), tones_.end(), s0 - toneL_ / 2,
                               [](const SuppressTone& t, int64_t v) { return t.c < v; });
    for (; it != tones_.end() && it->c - it->L / 2 < s0 + n; ++it) {
        const SuppressTone& t = *it;
        const int64_t a = std::max(s0, t.c - t.L / 2), b = std::min(s0 + n, t.c + t.L / 2);
        const std::complex<double> amp(t.re, t.im);
        for (int64_t s = a; s < b; ++s) {
            const int64_t j = s - (t.c - t.L / 2);
            const double u = (double)(s - t.c) / fs;
            const double h = 0.5 - 0.5 * std::cos(2 * M_PI * (double)j / t.L);
            const std::complex<double> m = h * amp * std::polar(1.0, 2 * M_PI * (t.f * u + 0.5 * t.k * u * u));
            y[s - s0] -= cf((float)m.real(), (float)m.imag());
        }
    }
}

bool Suppressor::touches(int64_t s0, int64_t n) const {
    if (!(src_.fs > 0) || n <= 0) return false;
    for (const auto& [a, b] : toneSpans_) {
        if (a >= s0 + n) break;
        if (b > s0) return true;
    }
    for (const auto& [a, b] : gaps_) {
        if (a >= s0 + n) break;
        if (b > s0) return true;
    }
    for (const Stage& st : stages_) {
        if (st.mask.boxes.empty() || st.mask.depth <= 0) continue;
        // A frame that covers a sample of the range has its center within N of it.
        const double a = (double)(s0 - st.n) / src_.fs - st.mask.rampS, b = (double)(s0 + n + st.n) / src_.fs + st.mask.rampS;
        for (const SuppressMask::B& x : st.mask.boxes) {
            if (x.t0 > b) break;
            if (x.t1 >= a) return true;
        }
    }
    return false;
}

int Suppressor::boxesIn(int64_t s0, int64_t s1) const {
    if (!(src_.fs > 0)) return 0;
    const double a = (double)s0 / src_.fs, b = (double)s1 / src_.fs;
    int k = 0;
    for (const Stage& st : stages_)
        for (const SuppressMask::B& x : st.mask.boxes) k += x.t1 >= a && x.t0 < b;
    for (const auto& [g0, g1] : gaps_) k += g1 > s0 && g0 < s1;
    return k;
}

bool Suppressor::read(int64_t s0, int64_t n, cf* out, const CancelFn& cancelled) const {
    if (n <= 0) return true;
    if (stages_.empty() && !gaps_.empty() && src_.file) {
        src_.file->read(src_.fp, s0, n, out);
        fillGaps(s0, n, out);
        return !cancelled();
    }
    if (stages_.empty() || !src_.file || !(src_.fs > 0)) {
        if (src_.file) src_.file->read(src_.fp, s0, n, out);
        else std::fill(out, out + n, cf(0, 0));
        return !cancelled();
    }
    return readStage(stages_.size() - 1, s0, n, out, cancelled);
}

// Pass `stage` on [s0, s0 + n): its input is the pass before, or the file.
bool Suppressor::readStage(size_t stage, int64_t s0, int64_t n, cf* out, const CancelFn& cancelled) const {
    const Stage& st = stages_[stage];
    const SuppressMask& mk = st.mask;
    const std::vector<float>& win = st.w;
    auto input = [&](int64_t a, int64_t len, cf* y) {
        if (stage == 0) {
            src_.file->read(src_.fp, a, len, y);
            subtractTones(a, len, y);
            fillGaps(a, len, y);
            return !cancelled();
        }
        return readStage(stage - 1, a, len, y, cancelled);
    };
    const double fs = src_.fs, fc = src_.fc;
    if (mk.boxes.empty() || mk.depth <= 0) return input(s0, n, out);
    const int N = st.n;
    const int64_t H = N / 4;
    // The frames that cover a sample of [s0, s0 + n): frame f is [f H, f H + N).
    const int64_t fA = floorDiv(s0 - N, H) + 1, fB = floorDiv(s0 + n - 1, H);
    const int64_t base = fA * H, len = fB * H + N - base;
    std::vector<cf> x((size_t)len);
    if (!input(base, len, x.data())) return false;
    std::copy(x.begin() + (s0 - base), x.begin() + (s0 - base + n), out);

    // The boxes that reach a frame of this block.
    const double rs = mk.rampS;
    const double tA = (double)base / fs - rs, tB = (double)(base + len) / fs + rs;
    std::vector<const SuppressMask::B*> act;
    for (const SuppressMask::B& b : mk.boxes) {
        if (b.t0 > tB) break;
        if (b.t1 >= tA) act.push_back(&b);
    }
    if (act.empty()) return true;

    auto fft = getFFT(N);
    const double binHz = fs / N;
    const float olaScale = 1.f / (1.5f * (float)N);  // the synthesis: the window sum, and the inverse FFT's 1/N
    const bool adaptive = suppressAdaptive(p_.method);
    const bool fill = p_.noiseFill && !adaptive;
    const double gMin = 1 - mk.depth;  // the lowest gain: the attenuation
    // Frames 4 apart do not overlap: each of the 4 phases runs in parallel.
    std::atomic<bool> ab{false};
    std::atomic<int64_t> changed{0};
    const int64_t frames = fB - fA + 1;
    for (int64_t ph = 0; ph < 4 && !ab; ++ph) {
        const int64_t cnt = (frames - ph + 3) / 4;
        if (cnt <= 0) continue;
        parallelFor((int)cnt, [&](int b, int e) {
            std::vector<float> R((size_t)N);
            std::vector<cf> X((size_t)N);
            std::vector<double> pw;
            for (int j = b; j < e; ++j) {
                if ((j & 31) == 0 && cancelled()) {
                    ab = true;
                    return;
                }
                const int64_t f = fA + ph + 4 * (int64_t)j;
                const double tc = (double)(f * H + N / 2) / fs;
                std::fill(R.begin(), R.end(), 0.f);
                bool any = false;
                for (const SuppressMask::B* bx : act) {
                    if (tc < bx->t0 - bx->rampS || tc > bx->t1 + bx->rampS) continue;
                    const double kl = (bx->f0 - bx->rampHz - fc) / binHz, kh = (bx->f1 + bx->rampHz - fc) / binHz;
                    const int64_t ka = std::max<int64_t>((int64_t)std::ceil(kl), -N / 2);
                    const int64_t kb = std::min<int64_t>((int64_t)std::floor(kh), N / 2 - 1);
                    for (int64_t k = ka; k <= kb; ++k) {
                        const float r = (float)mk.reduction(*bx, tc, fc + (double)k * binHz);
                        if (r <= 0) continue;
                        float& dst = R[(size_t)((k + N) % N)];
                        dst = std::max(dst, r);
                        any = true;
                    }
                }
                if (!any) continue;
                changed.fetch_add(1, std::memory_order_relaxed);
                const cf* xf = &x[(size_t)(f * H - base)];
                for (int i = 0; i < N; ++i) X[(size_t)i] = xf[i] * win[(size_t)i];
                fft->forward(X.data());
                // The noise in a bin of this frame: the 20th percentile of |X|^2 over the
                // bins, over -ln(0.8) (the 20th percentile of an exponential of mean 1).
                double sigma = 0;
                if (fill || adaptive) {
                    pw.resize((size_t)N);
                    for (int i = 0; i < N; ++i) pw[(size_t)i] = std::norm(X[(size_t)i]);
                    sigma = std::sqrt(percentileInPlace(pw, 0.2) / 0.22314355);
                }
                SplitMix rng{(uint64_t)f * 0xD1B54A32D192ED03ull ^ 0x5EEDull};
                if (adaptive) {
                    // The power of each bin, smoothed over +/- 2 bins (fewer "musical" gains).
                    pw.resize((size_t)N);
                    for (int i = 0; i < N; ++i) {
                        double a = 0;
                        for (int k = -2; k <= 2; ++k) a += std::norm(X[(size_t)((i + k + N) % N)]);
                        pw[(size_t)i] = a / 5;
                    }
                }
                const double noiseP = sigma * sigma;
                // The change: -R X, plus noise with the power that the bin lost. Overlap-add
                // of independent noise keeps 1/4 of its power at a hop of N / 4 with Hann
                // windows on both sides: the noise gets twice the amplitude.
                for (int i = 0; i < N; ++i) {
                    float r = R[(size_t)i];
                    double deficit = 0;  // adaptive: the power to put back, as a fraction of the noise
                    if (adaptive && r > 0) {
                        // m: the mask's shape (1 in the box, the ramp outside); G: the Wiener gain.
                        const double m = r / mk.depth, P = pw[(size_t)i];
                        const double G = std::clamp(P > 0 ? kAdaptiveBeta * noiseP / P : 1.0, gMin, 1.0);
                        const double g = 1 - m * (1 - G);
                        r = (float)(1 - g);
                        deficit = noiseP > 0 ? m * std::max(0.0, std::min(P, noiseP) - g * g * P) / noiseP : 0;
                    }
                    cf d = -r * X[(size_t)i];
                    if (fill || adaptive) {
                        const double u1 = rng.uniform(), u2 = rng.uniform();
                        if (r > 0) {
                            // Complex Gaussian with E|z|^2 = a^2: a Rayleigh magnitude, a uniform phase.
                            const double g = 1.0 - r;
                            const double a = 2.0 * sigma * std::sqrt(adaptive ? deficit : std::max(0.0, 1.0 - g * g));
                            const double m = a * std::sqrt(-std::log(u1));
                            d += cf((float)(m * std::cos(2 * M_PI * u2)), (float)(m * std::sin(2 * M_PI * u2)));
                        }
                    }
                    X[(size_t)i] = std::conj(d);
                }
                fft->forward(X.data());  // conj(fft(conj(D))) = N ifft(D)
                for (int i = 0; i < N; ++i) {
                    const int64_t idx = f * H + i - s0;
                    if (idx < 0 || idx >= n) continue;
                    out[idx] += std::conj(X[(size_t)i]) * (win[(size_t)i] * olaScale);
                }
            }
        });
    }
    changed_ += changed.load();
    return !ab;
}

// --------------------------------------------------------------------------
// JSON
// --------------------------------------------------------------------------
namespace {
struct RuleKey {
    const char* key;
    SuppressRange SuppressRules::*m;
};
constexpr RuleKey kRuleKeys[] = {{"freq_hz", &SuppressRules::freq},   {"bw_hz", &SuppressRules::bw},
                                 {"duration_s", &SuppressRules::dur}, {"power_dbfs", &SuppressRules::power},
                                 {"snr_db", &SuppressRules::snr},     {"start_s", &SuppressRules::time},
                                 {"sk", &SuppressRules::sk}};
}  // namespace

std::string suppressToJson(const DetectParams& d, const SuppressRules& r, const SuppressParams& p) {
    auto n = [](double v) { return jsonNumber(v); };
    auto b = [](bool v) { return std::string(v ? "true" : "false"); };
    std::string j = "{\"detect\": {\"nfft\": " + std::to_string(d.nfft) + ", \"window\": " +
                    jsonQuote(windowName((WindowType)d.window)) + ", \"resolution_s\": " + n(d.resolutionS) +
                    ", \"auto\": " + b(d.autoThreshold) + ", \"threshold_db\": " + n(d.thresholdDb) + ", \"gap_s\": " +
                    n(d.gapS) + ", \"gap_hz\": " + n(d.gapHz) + ", \"min_bw_hz\": " + n(d.minBwHz) +
                    ", \"min_duration_s\": " + n(d.minDurS) + "}, \"rules\": {";
    bool first = true;
    for (const RuleKey& k : kRuleKeys) {
        const SuppressRange& g = r.*k.m;
        if (!g.on) continue;
        j += std::string(first ? "" : ", ") + jsonQuote(k.key) + ": {\"lo\": " + n(g.lo) + ", \"hi\": " + n(g.hi) + "}";
        first = false;
    }
    const double att = p.attenuationDb >= kSuppressFullDb ? -1 : p.attenuationDb;
    j += "}, \"attenuation_db\": " + (att < 0 ? std::string("\"full\"") : n(att)) + ", \"margin_s\": " + n(p.marginS) +
         ", \"margin_hz\": " + n(p.marginHz) + ", \"ramp_s\": " + n(p.rampS) + ", \"ramp_hz\": " + n(p.rampHz) +
         ", \"noise_fill\": " + b(p.noiseFill) + ", \"nfft\": " + (p.nfft > 0 ? std::to_string(p.nfft) : std::string("\"auto\"")) +
         ", \"method\": " + jsonQuote(suppressMethodName((SuppressMethod)p.method)) + ", \"shaped\": " + b(p.shaped) + ", \"interpolate\": " + b(p.interpolate) + "}";
    return j;
}

bool suppressFromJson(const JsonValue& v, DetectParams& dOut, SuppressRules& rOut, SuppressParams& pOut, std::string& err) {
    if (v.type != JsonValue::Type::Object) {
        err = "the suppression settings are not a JSON object";
        return false;
    }
    DetectParams d = dOut;
    SuppressRules r;
    SuppressParams p = pOut;
    // A number in [lo, hi], or false with err.
    auto num = [&](const JsonValue& o, const char* key, double lo, double hi, double& out) {
        const JsonValue* x = o.get(key);
        if (!x) return true;
        if (x->type != JsonValue::Type::Number || !std::isfinite(x->num) || x->num < lo || x->num > hi) {
            err = std::string(key) + " must be a number from " + jsonNumber(lo) + " to " + jsonNumber(hi);
            return false;
        }
        out = x->num;
        return true;
    };
    auto pow2 = [&](const JsonValue& o, const char* key, int lo, int hi, int& out) {
        double x = out;
        if (!num(o, key, lo, hi, x)) return false;
        if (!isPow2((int)x) || x != std::floor(x)) {
            err = std::string(key) + " must be a power of two";
            return false;
        }
        out = (int)x;
        return true;
    };
    // The suppression's FFT size: "auto" or 0 (for each box), or a power of two.
    auto nfftAuto = [&](const JsonValue& o, int& out) {
        const JsonValue* x = o.get("nfft");
        if (!x) return true;
        if ((x->type == JsonValue::Type::String && x->str == "auto") || (x->type == JsonValue::Type::Number && x->num == 0)) {
            out = 0;
            return true;
        }
        if (x->type == JsonValue::Type::String) {
            err = "nfft must be \"auto\" or a power of two from 64 to 65536";
            return false;
        }
        return pow2(o, "nfft", 64, 1 << 16, out);
    };
    auto flag = [&](const JsonValue& o, const char* key, bool& out) {
        const JsonValue* x = o.get(key);
        if (!x) return true;
        if (x->type != JsonValue::Type::Bool) {
            err = std::string(key) + " must be true or false";
            return false;
        }
        out = x->b;
        return true;
    };
    if (const JsonValue* o = v.get("detect")) {
        if (o->type != JsonValue::Type::Object) {
            err = "detect must be an object";
            return false;
        }
        if (!pow2(*o, "nfft", 64, 1 << 16, d.nfft) || !num(*o, "resolution_s", 0, 1e6, d.resolutionS) ||
            !flag(*o, "auto", d.autoThreshold) || !num(*o, "threshold_db", -300, 300, d.thresholdDb) ||
            !num(*o, "gap_s", 0, 1e6, d.gapS) || !num(*o, "gap_hz", 0, 1e12, d.gapHz) ||
            !num(*o, "min_bw_hz", 0, 1e12, d.minBwHz) || !num(*o, "min_duration_s", 0, 1e6, d.minDurS))
            return false;
        if (const JsonValue* w = o->get("window")) {
            int k = 0;
            while (k < (int)WindowType::Count && w->str != windowName((WindowType)k)) ++k;
            if (w->type != JsonValue::Type::String || k == (int)WindowType::Count) {
                err = "detect.window is not a window name";
                return false;
            }
            d.window = k;
        }
    }
    if (const JsonValue* o = v.get("rules")) {
        if (o->type != JsonValue::Type::Object) {
            err = "rules must be an object";
            return false;
        }
        for (const JsonMember& m : o->obj) {
            const RuleKey* k = nullptr;
            for (const RuleKey& c : kRuleKeys)
                if (m.first == c.key) k = &c;
            if (!k) {
                err = "unknown rule '" + m.first + "' (freq_hz, bw_hz, duration_s, power_dbfs, snr_db, start_s)";
                return false;
            }
            SuppressRange& g = r.*k->m;
            g.on = true;
            g.lo = -1e300;
            g.hi = 1e300;
            if (m.second.type != JsonValue::Type::Object || !num(m.second, "lo", -1e300, 1e300, g.lo) ||
                !num(m.second, "hi", -1e300, 1e300, g.hi)) {
                if (err.empty()) err = "rule " + m.first + " must be {\"lo\": number, \"hi\": number}";
                else err = std::string("rule ").append(m.first).append(": ").append(err);
                return false;
            }
            if (g.hi < g.lo) {
                err = "rule " + m.first + ": hi is below lo";
                return false;
            }
        }
    }
    if (const JsonValue* a = v.get("attenuation_db")) {
        if (a->type == JsonValue::Type::String && a->str == "full") p.attenuationDb = kSuppressFullDb;
        else if (!num(v, "attenuation_db", 0, kSuppressFullDb, p.attenuationDb)) {
            err = "attenuation_db must be \"full\" or a number from 0 to 200";
            return false;
        }
    }
    if (!num(v, "margin_s", 0, 1e6, p.marginS) || !num(v, "margin_hz", 0, 1e12, p.marginHz) ||
        !num(v, "ramp_s", 0, 1e6, p.rampS) || !num(v, "ramp_hz", 0, 1e12, p.rampHz) || !flag(v, "noise_fill", p.noiseFill) || !flag(v, "shaped", p.shaped) ||
        !flag(v, "interpolate", p.interpolate) ||
        !nfftAuto(v, p.nfft))
        return false;
    if (const JsonValue* m = v.get("method")) {
        int k = 0;
        while (k < (int)SuppressMethod::Count && !(m->type == JsonValue::Type::String && m->str == suppressMethodName((SuppressMethod)k)))
            ++k;
        if (k == (int)SuppressMethod::Count) {
            err = "method must be \"fixed\", \"adaptive\" or \"cancel\"";
            return false;
        }
        p.method = k;
    }
    dOut = d;
    rOut = r;
    pOut = p;
    return true;
}
