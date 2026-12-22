// The scan, the previews and the render of the Suppression window (issue
// #161): they use the detection (detect.cpp, analysis.cpp), so they are apart
// from suppress.cpp, which the export links.
#include <algorithm>
#include <chrono>
#include <cmath>

#include "dsp/dsp.h"
#include "dsp/suppress.h"

namespace {

constexpr double kTiny = 1e-30;
inline double dB(double p) { return 10.0 * std::log10(std::max(p, kTiny)); }

// The value at fraction q of v (v is reordered).
double percentileInPlace(std::vector<double>& v, double q) {
    if (v.empty()) return 0;
    const size_t k = std::min(v.size() - 1, (size_t)std::llround(q * (double)(v.size() - 1)));
    std::nth_element(v.begin(), v.begin() + (ptrdiff_t)k, v.end());
    return v[k];
}

// The spectrogram of [s0, s0 + frames * hop + ...) in g (the mean power of
// each fftshifted bin in each row), scaled so that a full-scale tone in one
// bin reads 1. read(s, n, y) gives samples [s, s + n). g4 (optional): the mean
// of the square of that power, for the spectral kurtosis.
bool spectrogram(const std::function<bool(int64_t, int64_t, cf*)>& read, int64_t s0, const SuppressGeom& geo,
                 DetectGrid& g, const CancelFn& cancelled, Progress* progress, DetectGrid* g4 = nullptr) {
    const int nfft = geo.nfft;
    const int64_t hop = geo.hop, frames = geo.frames, F = geo.F;
    g.rows = geo.rows;
    g.nfft = nfft;
    g.cell.assign((size_t)(geo.rows * nfft), 0.0);
    if (g4) {
        g4->rows = geo.rows;
        g4->nfft = nfft;
        g4->cell.assign((size_t)(geo.rows * nfft), 0.0);
    }
    const std::vector<float> w = makeWindow((WindowType)geo.window, nfft);
    double ws = 0;
    for (float v : w) ws += v;
    const double norm = 1.0 / std::max(kTiny, ws * ws);
    auto fft = getFFT(nfft);
    const int64_t fpb = std::max<int64_t>(1, (1 << 21) / hop);  // frames in a block
    if (progress) progress->reset(frames);
    std::vector<cf> y, buf;
    for (int64_t first = 0; first < frames; first += fpb) {
        const int64_t cnt = std::min(fpb, frames - first);
        const int64_t len = (cnt - 1) * hop + nfft;
        y.resize((size_t)len);
        if (!read(s0 + first * hop, len, y.data())) return false;
        buf.resize((size_t)(cnt * nfft));
        std::atomic<bool> ab{false};
        parallelFor((int)cnt, [&](int b, int e) {
            for (int f = b; f < e; ++f) {
                if ((f & 63) == 0 && cancelled()) {
                    ab = true;
                    return;
                }
                cf* X = &buf[(size_t)f * nfft];
                for (int i = 0; i < nfft; ++i) X[i] = y[(size_t)((int64_t)f * hop + i)] * w[i];
                fft->forward(X);
            }
        }, 16);
        if (ab) return false;
        parallelFor(nfft, [&](int b, int e) {
            for (int64_t f = 0; f < cnt; ++f) {
                double* row = g.row((first + f) / F);
                const cf* X = &buf[(size_t)(f * nfft)];
                double* row4 = g4 ? g4->row((first + f) / F) : nullptr;
                for (int i = b; i < e; ++i) {
                    const double pw = std::norm(X[(i + nfft / 2) % nfft]) * norm;
                    row[i] += pw;
                    if (row4) row4[i] += pw * pw;
                }
            }
        }, 64);
        if (progress) progress->add(cnt);
        if (cancelled()) return false;
    }
    for (int64_t rw = 0; rw < geo.rows; ++rw) {
        const double c = 1.0 / (double)std::min(F, frames - rw * F);
        for (int i = 0; i < nfft; ++i) g.row(rw)[i] *= c;
        if (g4)
            for (int i = 0; i < nfft; ++i) g4->row(rw)[i] *= c;
    }
    return true;
}

}  // namespace

// --------------------------------------------------------------------------
// The scan
// --------------------------------------------------------------------------
std::shared_ptr<SuppressScanRes> suppressScan(const SuppressScanReq& r, const CancelFn& cancelled, Progress* progress) {
    const auto start = std::chrono::steady_clock::now();
    auto res = std::make_shared<SuppressScanRes>();
    res->req = r;
    const Source& src = r.src;
    const DetectParams& p = r.detect;
    if (!src.file) {
        res->err = "Open a file first.";
        return res;
    }
    const double fs = src.fs;
    const int nfft = std::clamp(nextPow2(p.nfft), 64, 1 << 16);
    const int64_t n = r.s1 - r.s0;
    if (!(fs > 0) || n < nfft) {
        res->err = "The region is shorter than the FFT size. Select a longer region or a smaller FFT size.";
        return res;
    }
    // The layout of doDetect (analysis.cpp), at the file's rate.
    SuppressGeom& geo = res->geom;
    geo.nfft = nfft;
    geo.window = p.window;
    geo.hop = nfft / 2;
    geo.frames = (n - nfft) / geo.hop + 1;
    const int64_t maxRows = std::clamp<int64_t>(p.maxRows, 16, std::max<int64_t>(16, (int64_t)(8 << 20) / nfft));
    int64_t F = p.resolutionS > 0 ? std::max<int64_t>(1, (int64_t)std::llround(p.resolutionS * fs / (double)geo.hop))
                                  : std::min<int64_t>(4, std::max<int64_t>(1, geo.frames / 16));
    F = std::max(F, (geo.frames + maxRows - 1) / maxRows);
    geo.F = F;
    geo.rows = (geo.frames + F - 1) / F;

    DetectRes& d = res->detect;
    d.nfft = nfft;
    d.fftsPerRow = (int)F;
    d.rows = (int)geo.rows;
    d.rowS = (double)(F * geo.hop) / fs;
    const double binHz = fs / nfft, enbw = windowEnbw(p.window, nfft);
    d.rbwHz = enbw * binHz;

    DetectGrid grid, grid4;
    const IqFile* file = src.file.get();
    auto read = [&](int64_t s, int64_t len, cf* y) {
        file->read(src.fp, s, len, y);
        return !cancelled();
    };
    if (!spectrogram(read, r.s0, geo, grid, cancelled, progress, &grid4)) return nullptr;

    // The searched bins.
    int ka = 0, kb = nfft;
    if (r.bandHi > r.bandLo) {
        const double kl = (r.bandLo - src.fc) / binHz + nfft / 2 + 0.5, kh = (r.bandHi - src.fc) / binHz + nfft / 2 - 0.5;
        ka = std::clamp((int)std::ceil(kl), 0, nfft - 1);
        kb = std::clamp((int)std::floor(kh) + 1, ka + 1, nfft);
    }
    auto binLo = [&](int k) { return src.fc + (k - nfft / 2 - 0.5) * binHz; };
    d.searchLo = binLo(ka);
    d.searchHi = binLo(kb);
    d.noiseDb = dB(detectNoiseFloor(grid, ka, kb, F));
    d.thresholdDb = p.autoThreshold ? d.noiseDb + p.thresholdDb : p.thresholdDb;
    if (cancelled()) return nullptr;

    DetectGroupParams gp;
    gp.ka = ka;
    gp.kb = kb;
    gp.thr = std::pow(10.0, d.thresholdDb / 10);
    gp.gapRows = p.gapS > 0 ? (int64_t)std::llround(p.gapS / d.rowS) : 2;
    gp.gapBins = p.gapHz > 0 ? (int)std::min<double>(nfft, std::llround(p.gapHz / binHz)) : 3;
    std::vector<DetectGroup> groups;
    std::vector<int> owner;
    switch (detectGroups(grid, gp, cancelled, groups, &owner)) {
        case DetectGroupStatus::Ok: break;
        case DetectGroupStatus::TooManyCells: res->err = "Too many cells are over the threshold. Raise the threshold."; return res;
        case DetectGroupStatus::Cancelled: return nullptr;
    }
    DetectScale sc;
    sc.center = src.fc;
    sc.binHz = binHz;
    sc.enbw = enbw;
    sc.noiseLin = std::pow(10.0, d.noiseDb / 10);
    sc.rowTime = [&](int64_t rw) { return (double)(r.s0 + std::min(n, rw * F * geo.hop)) / fs; };
    detectMeasure(groups, nfft, sc, p, d.sig, d.truncated);

    // The shape of each signal: its own cells in its box, not those of the
    // signals that cross the box (issue #167).
    const double rowDt = (double)(F * geo.hop) / fs;
    res->shapes.reserve(d.sig.size());
    for (const Detection& u : d.sig) {
        auto sh = std::make_shared<SuppressShape>();
        const int64_t ra = std::clamp<int64_t>((int64_t)std::floor((u.t0 - sc.rowTime(0)) / rowDt + 1e-9), 0, geo.rows - 1);
        const int64_t rb = std::clamp<int64_t>((int64_t)std::ceil((u.t1 - sc.rowTime(0)) / rowDt - 1e-9), ra + 1, geo.rows);
        const int k0 = std::clamp((int)std::lround((u.fLo - src.fc) / binHz + nfft / 2 + 0.5), 0, nfft - 1);
        const int k1 = std::clamp((int)std::lround((u.fHi - src.fc) / binHz + nfft / 2 - 0.5), k0, nfft - 1);
        sh->t0 = sc.rowTime(0) + (double)ra * rowDt;
        sh->dt = rowDt;
        sh->f0 = binLo(k0);
        sh->df = binHz;
        sh->rows = (int)(rb - ra);
        sh->bins = k1 - k0 + 1;
        sh->on.assign((size_t)sh->rows * sh->bins, 0);
        // Its spectral kurtosis: V of each of its cells (the M FFTs of the row: S1 = M mean,
        // S2 = M mean of squares), weighted by the cell's power.
        double vw = 0, ww = 0;
        for (int64_t rw = ra; rw < rb; ++rw) {
            const double* row = grid.row(rw);
            const double* row4 = grid4.row(rw);
            const double M = (double)std::min(F, geo.frames - rw * F);
            const int* own = &owner[(size_t)rw * (size_t)nfft];
            for (int k = k0; k <= k1; ++k) {
                const bool on = own[k] == u.group;
                sh->on[(size_t)(rw - ra) * sh->bins + (k - k0)] = on;
                if (on && M >= 2 && row[k] > 0) {
                    const double V = (M + 1) / (M - 1) * (row4[k] / (row[k] * row[k]) - 1);  // M S2 / S1^2 = mean4 / mean^2
                    vw += row[k] * V;
                    ww += row[k];
                }
            }
        }
        if (ww > 0) sh->sk = vw / ww;
        res->shapes.push_back(std::move(sh));
    }

    detectImage(grid, d);
    d.tLo = sc.rowTime(0);
    d.tHi = (double)(r.s0 + geo.rows * F * geo.hop) / fs;
    d.fLo = binLo(0);
    d.fHi = binLo(nfft);
    std::vector<double> v(d.img.begin(), d.img.end());
    d.dispLo = (float)(d.noiseDb - 5);
    d.dispHi = (float)std::max(d.thresholdDb + 20, percentileInPlace(v, 0.999));
    res->seconds = std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
    return res;
}

void suppressPreview(const DetectRes& d, const SuppressMask& m, const SuppressParams& p, std::vector<float>& out) {
    out = d.img;
    const int W = d.imgW, Hh = d.imgH;
    if (W <= 0 || Hh <= 0 || m.boxes.empty() || m.depth <= 0) return;
    const double dt = (d.tHi - d.tLo) / W, df = (d.fHi - d.fLo) / Hh;
    if (!(dt > 0) || !(df > 0)) return;
    std::vector<float> g((size_t)W * Hh, 1.f);
    for (const SuppressMask::B& b : m.boxes) {
        const int xa = std::max(0, (int)std::floor((b.t0 - m.rampS - d.tLo) / dt));
        const int xb = std::min(W - 1, (int)std::ceil((b.t1 + m.rampS - d.tLo) / dt));
        // Row 0 is the top (the largest frequency).
        const int ya = std::max(0, (int)std::floor((d.fHi - (b.f1 + m.rampHz)) / df));
        const int yb = std::min(Hh - 1, (int)std::ceil((d.fHi - (b.f0 - m.rampHz)) / df));
        for (int y = ya; y <= yb; ++y) {
            const double f = d.fHi - (y + 0.5) * df;
            for (int x = xa; x <= xb; ++x) {
                const double t = d.tLo + (x + 0.5) * dt;
                float& gg = g[(size_t)y * W + x];
                gg = std::min(gg, (float)(1 - m.reduction(b, t, f)));
            }
        }
    }
    const double noise = std::pow(10.0, d.noiseDb / 10);
    const bool adaptive = suppressAdaptive(p.method);  // Cancel: the gain on what it leaves
    for (size_t i = 0; i < out.size(); ++i) {
        const double gg = g[i];
        if (gg >= 1) continue;
        const double P = std::pow(10.0, out[i] / 10.0);
        double pw;
        if (adaptive) {  // as Suppressor::read: the Wiener gain, then the noise back up to the floor
            const double mm = (1 - gg) / m.depth;
            const double G = std::clamp(P > 0 ? kAdaptiveBeta * noise / P : 1.0, 1 - m.depth, 1.0);
            const double g = 1 - mm * (1 - G);
            pw = g * g * P + mm * std::max(0.0, std::min(P, noise) - g * g * P);
        } else {
            pw = gg * gg * P;
            if (p.noiseFill) pw += (1 - gg * gg) * noise;
        }
        out[i] = (float)std::max(-200.0, dB(pw));
    }
}

std::shared_ptr<SuppressRenderRes> suppressRender(const SuppressRenderReq& r, const CancelFn& cancelled, Progress* progress) {
    const auto start = std::chrono::steady_clock::now();
    auto res = std::make_shared<SuppressRenderRes>();
    res->req = r;
    if (!r.scan.src.file || r.geom.nfft <= 0 || r.geom.frames <= 0) {
        res->err = "There is no scan to render.";
        return res;
    }
    const Source& src = r.scan.src;
    const Suppressor sup(src, r.boxes, r.params, cancelled);
    auto read = [&](int64_t s, int64_t len, cf* y) { return sup.read(s, len, y, cancelled); };
    auto readFile = [&](int64_t s, int64_t len, cf* y) {
        src.file->read(src.fp, s, len, y);
        return !cancelled();
    };
    DetectGrid before, grid;
    if (!spectrogram(readFile, r.scan.s0, r.geom, before, cancelled, nullptr)) return nullptr;
    if (!spectrogram(read, r.scan.s0, r.geom, grid, cancelled, progress)) return nullptr;

    // The numbers: each cell at its center (time of the row's middle, the bin's frequency).
    const SuppressMask m = suppressMask(r.boxes, r.params, src.fs);
    const int nfft = r.geom.nfft;
    const double binHz = src.fs / nfft, rowS = (double)(r.geom.F * r.geom.hop) / src.fs;
    const int nSup = sup.nfft();
    const double guardS = m.rampS + 0.5 * rowS + (double)(nSup + nfft) / src.fs;
    // The scan's window (Blackman-Harris) spreads a change over +/- 4 of its bins.
    const double guardHz = m.rampHz + 4 * binHz + 4 * src.fs / nSup;
    double inB = 0, inA = 0, outB = 0, outA = 0, outMax = 0;
    int64_t inN = 0, outN = 0;
    for (int64_t rw = 0; rw < grid.rows; ++rw) {
        const double t = (double)r.scan.s0 / src.fs + (rw + 0.5) * rowS;
        std::vector<const SuppressMask::B*> near;
        for (const SuppressMask::B& b : m.boxes)
            if (t >= b.t0 - guardS && t <= b.t1 + guardS) near.push_back(&b);
        const double* rb = before.row(rw);
        const double* ra = grid.row(rw);
        for (int k = 0; k < nfft; ++k) {
            const double f = src.fc + (k - nfft / 2) * binHz;
            // Inside: the mask is full over the cell's whole row and bin (its center and
            // corners). Outside: nothing that a box changes reaches the cell: the ramp, the
            // suppression's window and the scan's.
            bool inside = false, reached = false;
            for (const SuppressMask::B* b : near) {
                const double full = 0.999 * m.depth;
                inside |= m.reduction(*b, t, f) >= full && m.reduction(*b, t - 0.5 * rowS, f - binHz) >= full &&
                          m.reduction(*b, t + 0.5 * rowS, f - binHz) >= full &&
                          m.reduction(*b, t - 0.5 * rowS, f + binHz) >= full &&
                          m.reduction(*b, t + 0.5 * rowS, f + binHz) >= full;
                reached |= t >= b->t0 - guardS && t <= b->t1 + guardS && f >= b->f0 - guardHz && f <= b->f1 + guardHz;
            }
            if (inside) {
                inB += rb[k];
                inA += ra[k];
                ++inN;
            } else if (!reached) {
                outB += rb[k];
                outA += ra[k];
                ++outN;
                if (rb[k] > 0 && ra[k] > 0) outMax = std::max(outMax, std::fabs(dB(ra[k]) - dB(rb[k])));
            }
        }
    }
    res->noiseDb = dB(detectNoiseFloor(before, 0, nfft, r.geom.F));
    res->inCells = inN;
    res->outCells = outN;
    res->inChangeDb = inN ? dB(inA) - dB(inB) : 0;
    res->inOverNoiseDb = inN ? dB(inA / (double)inN) - res->noiseDb : 0;
    res->outChangeDb = outN ? dB(outA) - dB(outB) : 0;
    res->outMaxDb = outMax;
    DetectRes d;
    detectImage(grid, d);
    res->img = std::move(d.img);
    res->imgW = d.imgW;
    res->imgH = d.imgH;
    res->seconds = std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
    return res;
}

