// Analysis self-test (issue #111): each kind of the Analysis window on
// signals with known values, most of them from the signal generator. Exit
// status is nonzero on failure.

#include <chrono>
#include <cmath>
#include <complex>
#include <cstdio>
#include <cstdlib>
#include <functional>
#include <random>
#include <memory>
#include <cstring>
#include <thread>
#include <string>
#include <vector>

#include "dsp/analysis.h"
#include "dsp/detect.h"
#include "io/iq_file.h"
#include "common/os.h"
#include "siggen/siggen.h"

namespace {
int failures = 0;
std::string g_dir;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}
bool near(double a, double b, double tol) { return std::isfinite(a) && std::abs(a - b) <= tol; }
std::string fmt(const char* f, double a, double b = 0) {
    char s[200];
    snprintf(s, sizeof s, f, a, b);
    return s;
}

using cvec = std::vector<std::complex<float>>;

// Writes x as a cf32 file and returns a source for it.
Source writeFile(const std::string& name, const cvec& x, double fs, double fc) {
    const std::string path = g_dir + "/" + name + ".cf32";
    FILE* f = fopen(path.c_str(), "wb");
    fwrite(x.data(), sizeof(x[0]), x.size(), f);
    fclose(f);
    std::string err;
    Source s;
    s.file = IqFile::open(path, err);
    if (!s.file) {
        printf("cannot open %s: %s\n", path.c_str(), err.c_str());
        exit(1);
    }
    s.fp.fmt = SampleFormat::CF32;
    s.fs = fs;
    s.fc = fc;
    return s;
}

cvec generate(const WaveformParams& p, int64_t n) {
    cvec x((size_t)n);
    SigGen g(p);
    g.generate(x.data(), n);
    return x;
}

AnaReq request(AnaKind k, const Source& s, int64_t n) {
    AnaReq r;
    r.kind = k;
    r.reg.src = s;
    r.reg.s0 = 0;
    r.reg.s1 = n;
    return r;
}

std::shared_ptr<AnaRes> run(const AnaReq& r) {
    auto res = computeAnalysis(r, [] { return false; });
    if (!res) {
        printf("  analysis returned nothing\n");
        exit(1);
    }
    if (!res->err.empty()) printf("  (error: %s)\n", res->err.c_str());
    return res;
}

void testMeasure() {
    printf("measurements\n");
    const double fs = 1e6, fc = 100e6;
    WaveformParams p;
    p.mode = GenMode::CW;
    p.rate = fs;
    p.fc = fc;
    p.offset = 100e3;
    p.ampDb = -6;
    p.dcI = 0.05;
    p.iqGainDb = 0.5;
    p.iqPhaseDeg = 3;
    p.noise = true;
    p.snrDb = 40;
    const int64_t n = 1 << 20;
    const Source s = writeFile("cw", generate(p, n), fs, fc);
    auto r = run(request(AnaKind::Measure, s, n));
    const MeasureRes& m = r->measure;
    check(near(m.meanDb, -6.0, 0.3), fmt("mean power %.2f dBFS (about -6)", m.meanDb));
    check(near(m.carrierHz, fc + 100e3, 5), fmt("carrier %.1f Hz from 100.1 MHz", m.carrierHz - (fc + 100e3)));
    check(near(m.dcI, 0.05, 0.002) && near(m.dcQ, 0, 0.002), fmt("DC offset I %.4f, Q %.4f", m.dcI, m.dcQ));
    check(near(m.gainImbDb, -0.5, 0.05), fmt("I/Q gain imbalance %.3f dB (I over Q: -0.5)", m.gainImbDb));
    check(near(m.phaseImbDeg, 3, 0.2), fmt("I/Q phase imbalance %.3f degrees (3)", m.phaseImbDeg));
    check(m.paprDb < 3, fmt("PAPR of a tone %.2f dB (small)", m.paprDb));
    check(m.snrDb > 30, fmt("SNR in the occupied bandwidth %.1f dB", m.snrDb));

    // a flat band of 201 tones, 1 kHz apart: the occupied bandwidth is about 200 kHz
    cvec x((size_t)n);
    std::mt19937 rng(7);
    std::uniform_real_distribution<double> ph(0, 2 * M_PI);
    std::vector<double> phases(201);
    for (auto& v : phases) v = ph(rng);
    for (int64_t k = 0; k < n; ++k) {
        std::complex<double> v = 0;
        for (int t = 0; t < 201; ++t) v += std::polar(0.02, 2 * M_PI * (t - 100) * 1e3 * k / fs + phases[t]);
        x[k] = std::complex<float>(v);
    }
    const Source sb = writeFile("band", x, fs, fc);
    auto rb = run(request(AnaKind::Measure, sb, n));
    check(near(rb->measure.obwHz, 200e3, 6e3), fmt("99 %% occupied bandwidth %.0f Hz (about 200 kHz)", rb->measure.obwHz));
    check(near(rb->measure.centroidHz, fc, 500), fmt("centroid %.0f Hz from the center", rb->measure.centroidHz - fc));
    check(rb->measure.paprDb > 5, fmt("PAPR of 201 tones %.1f dB (large)", rb->measure.paprDb));
}

void testSpectrum() {
    printf("spectrum\n");
    const double fs = 1e6, fc = 0;
    const int64_t n = 1 << 21;
    cvec x((size_t)n);
    for (int64_t k = 0; k < n; ++k) {
        const double t = (double)k / fs;
        x[k] = std::complex<float>(std::polar(std::pow(10.0, -10 / 20.0), 2 * M_PI * 50e3 * t) +
                                   std::polar(std::pow(10.0, -40 / 20.0), 2 * M_PI * -200e3 * t));
    }
    const Source s = writeFile("two_tones", x, fs, fc);
    AnaReq q = request(AnaKind::Spectrum, s, n);
    q.spectrum.nfft = 65536;
    q.spectrum.band = true;
    q.spectrum.fLo = 40e3;
    q.spectrum.fHi = 60e3;
    auto r = run(q);
    const SpectrumRes& sp = r->spectrum;
    auto peakNear = [&](double f) {
        double best = -300;
        for (size_t i = 0; i < sp.f.size(); ++i)
            if (std::abs(sp.f[i] - f) < 50) best = std::max(best, sp.avgDb[i]);
        return best;
    };
    check(near(peakNear(50e3), -10, 1.0), fmt("tone at 50 kHz reads %.2f dBFS (-10)", peakNear(50e3)));
    check(near(peakNear(-200e3), -40, 1.0), fmt("tone at -200 kHz reads %.2f dBFS (-40)", peakNear(-200e3)));
    check(near(sp.bandDb, -10, 0.1), fmt("channel power 40 to 60 kHz %.3f dBFS (-10)", sp.bandDb));
    check(sp.acprLoDb < -60 && sp.acprHiDb < -60, fmt("ACPR %.1f / %.1f dBc (none)", sp.acprLoDb, sp.acprHiDb));
    check(near(sp.totalDb, 10 * std::log10(0.1 + 1e-4), 0.1), fmt("total power %.3f dBFS", sp.totalDb));
    check(sp.averages == (n - 65536) / 32768 + 1, fmt("averages %.0f", (double)sp.averages));
    check(near(sp.rbwHz, 1.9 * fs / 65536, 0.2 * fs / 65536), fmt("RBW %.2f Hz", sp.rbwHz));
    check(sp.density.cols == 0, "no density when it is not asked for");
}

// The persistence spectrum (issue #148): noise, a carrier, and at +300 kHz a
// carrier of -20 dBFS that goes to -50 dBFS for 2 % of the time.
void testDensity() {
    printf("persistence spectrum\n");
    const double fs = 1e6, fc = 10e6;
    const int64_t n = 1 << 21;
    cvec x((size_t)n);
    std::mt19937 rng(7);
    std::normal_distribution<float> g(0.f, 1e-3f);
    for (int64_t k = 0; k < n; ++k) {
        const double t = (double)k / fs;
        const double a = k % 102400 < 2048 ? -50 : -20;
        const bool burst = k % 102400 >= 51200 && k % 102400 < 52224;  // 1 % of the time, at -300 kHz
        x[k] = std::complex<float>(std::polar(std::pow(10.0, a / 20), 2 * M_PI * 300e3 * t) +
                                   std::polar(burst ? 0.01 : 0.0, 2 * M_PI * -300e3 * t)) +
               std::complex<float>(g(rng), g(rng));
    }
    const Source s = writeFile("density", x, fs, fc);
    AnaReq q = request(AnaKind::Spectrum, s, n);
    std::string err;
    check(anaSetOptions(q, "nfft=256,overlap=0,density=1,density-step=0.5", err), "the options " + err);
    auto r = run(q);
    const DensityImage& d = r->spectrum.density;
    check(d.cols == 256 && d.step == 0.5 && near(d.f0, fc - fs / 2 - fs / 512, 1) && near(d.f1, fc + fs / 2 - fs / 512, 1), "the size and the band");
    check((int64_t)d.ffts == r->spectrum.averages, "one count for each FFT");
    auto part = [&](int c, double lo, double hi) {
        double p = 0;
        for (int k = 0; k < d.levels; ++k) {
            const double v = d.db0 + (k + 0.5) * d.step;
            if (v >= lo && v < hi) p += d.frac[(size_t)k * (size_t)d.cols + (size_t)c];
        }
        return p;
    };
    double worst = 0;
    for (int c = 0; c < d.cols; ++c) worst = std::max(worst, std::abs(part(c, -1e9, 1e9) - 1));
    check(worst < 1e-5, fmt("each column adds up to 1 (error %.1g)", worst));
    const int hi = (int)((fc + 300e3 - d.f0) / (d.f1 - d.f0) * d.cols), lo = (int)((fc - 300e3 - d.f0) / (d.f1 - d.f0) * d.cols);
    check(near(part(hi, -58, -45), 0.02, 0.004), fmt("2 %% of the time at the low level: %.4f", part(hi, -58, -45)));
    check(near(part(hi, -30, -15), 0.98, 0.004), fmt("98 %% of the time at the high level: %.4f", part(hi, -30, -15)));
    check(near(part(lo, -48, -38), 0.01, 0.003), fmt("a burst of 1 %%, 40 dB under the carrier: %.4f", part(lo, -48, -38)));
    // Larger FFTs: pooled to kDensityCols columns. The other results do not change.
    q.spectrum.nfft = 8192;
    r = run(q);
    check(r->spectrum.density.cols == kDensityCols && r->spectrum.f.size() == 8192, "8192 bins in 2048 columns");
    const std::string csv = analysisReport(*r), js = analysisReportJson(*r);
    check(csv.find("density_freq_hz,density_dbfs,fraction") != std::string::npos && js.find("\"density\"") != std::string::npos,
          "the reports have the density");
    check(!anaSetOptions(q, "density-step=0", err), "refused: a step of 0");
}

void testHistogram() {
    printf("histograms and CCDF\n");
    const double fs = 1e6;
    const int64_t n = 1 << 20;
    cvec x((size_t)n);
    std::mt19937 rng(3);
    std::normal_distribution<float> g(0, (float)std::sqrt(0.5));
    for (auto& v : x) v = {g(rng), g(rng)};
    const Source s = writeFile("noise", x, fs, 0);
    auto r = run(request(AnaKind::Histogram, s, n));
    const HistogramRes& h = r->hist;
    check(near(h.papr1e2, 10 * std::log10(std::log(100.0)), 0.2), fmt("Gaussian CCDF at 1 %%: %.2f dB (6.63)", h.papr1e2));
    check(near(h.papr1e3, 10 * std::log10(std::log(1000.0)), 0.25), fmt("at 0.1 %%: %.2f dB (8.39)", h.papr1e3));
    check(near(h.h[(int)HistQty::I].stdev, std::sqrt(0.5), 0.01), fmt("I standard deviation %.4f (0.707)", h.h[(int)HistQty::I].stdev));
    check(near(h.h[(int)HistQty::I].mean, 0, 0.005), "I mean is 0");
    double total = 0;
    for (double c : h.h[(int)HistQty::PM].counts) total += c;
    check(total == (double)n, "every sample is in the PM histogram");
}

// QPSK, rectangular symbols at 125 kBd, 8 samples a symbol, on a carrier offset of 7 kHz.
cvec qpsk(int64_t n, double fs, double off, double baud, std::vector<int>* sym = nullptr, uint32_t seed = 5) {
    std::mt19937 rng(seed);
    cvec x((size_t)n);
    const int64_t sps = (int64_t)std::llround(fs / baud);
    int q = 0;
    for (int64_t k = 0; k < n; ++k) {
        if (k % sps == 0) {
            q = (int)(rng() % 4);
            if (sym) sym->push_back(q);
        }
        const double a = M_PI / 4 + q * M_PI / 2;
        x[k] = std::complex<float>(std::polar(0.5, a + 2 * M_PI * off * k / fs));
    }
    return x;
}

void testConstellation() {
    printf("constellation\n");
    const double fs = 1e6, baud = 125e3;
    const int64_t n = 1 << 18;
    const Source s = writeFile("qpsk", qpsk(n, fs, 7e3, baud), fs, 0);
    AnaReq q = request(AnaKind::Constellation, s, n);
    q.cons.carrier = (int)CarrierFix::PowerN;
    q.cons.power = 4;
    q.cons.symbolRate = baud;
    q.cons.symbolT0 = 0.5 / baud;
    auto r = run(q);
    const ConstellationRes& c = r->cons;
    check(near(c.removedHz, 7e3, 5), fmt("removed offset %.2f Hz (7000)", c.removedHz));
    double err = 0;
    for (size_t i = 0; i < c.xs.size(); ++i) {
        const double ix = c.xs[i] >= 0 ? M_SQRT1_2 : -M_SQRT1_2, iy = c.ys[i] >= 0 ? M_SQRT1_2 : -M_SQRT1_2;
        err += std::hypot(c.xs[i] - ix, c.ys[i] - iy);
    }
    err /= std::max<size_t>(1, c.xs.size());
    check(err < 0.05, fmt("the points are on the 4 QPSK points (mean error %.4f)", err));
    check(near(c.rmsMag, 1, 0.01), fmt("normalized RMS %.4f", c.rmsMag));
    double dens = 0;
    for (float v : c.density) dens += v;
    check(dens > 0.99 * (double)r->used, "the density has all the points");
}

void testPulses() {
    printf("pulses\n");
    const double fs = 10e6;
    WaveformParams p;
    p.mode = GenMode::Pulsed;
    p.rate = fs;
    p.fc = 1e9;
    p.offset = 1e6;
    p.ampDb = -6;
    p.pri = 100e-6;
    p.pw = 10e-6;
    p.startDelay = 20e-6;
    p.noise = true;
    p.snrDb = 40;
    p.intra = IntraMod::LfmUp;
    p.chirpBw = 2e6;
    const int64_t n = (int64_t)(fs * 0.01);  // 10 ms: 100 pulses
    const Source s = writeFile("pulses", generate(p, n), fs, p.fc);
    auto r = run(request(AnaKind::Pulses, s, n));
    const PulseRes& pr = r->pulse;
    check(pr.pulses.size() == 100, fmt("%.0f pulses (100)", (double)pr.pulses.size()));
    if (!pr.pulses.empty()) {
        const Pulse& u = pr.pulses[1];
        check(near(u.toa, 120e-6, 0.2e-6), fmt("TOA of the second pulse %.3f us (120)", u.toa * 1e6));
        check(near(u.width, 10e-6, 0.2e-6), fmt("width %.3f us (10)", u.width * 1e6));
        check(near(u.pri, 100e-6, 0.05e-6), fmt("PRI %.4f us (100)", u.pri * 1e6));
        check(near(u.freqHz, p.fc + 1e6, 30e3), fmt("frequency %.0f Hz from fc + 1 MHz", u.freqHz - p.fc - 1e6));
        check(near(u.chirpHzPerS, 2e6 / 10e-6, 0.1 * 2e6 / 10e-6), fmt("chirp %.3g Hz/s (2e11)", u.chirpHzPerS));
        check(near(u.peakDb, -6, 0.5), fmt("peak %.2f dBFS (-6)", u.peakDb));
        check(u.rise < 0.3e-6, fmt("rise time of a rectangular pulse %.3f us", u.rise * 1e6));
    }
    check(pr.priGroups.size() == 1, fmt("PRI groups %.0f (1: fixed)", (double)pr.priGroups.size()));
    check(near(pr.dutyCycle, 0.1, 0.005), fmt("duty cycle %.4f (0.1)", pr.dutyCycle));
    check((int)pr.overlayDb.size() == std::min<int>(200, (int)pr.pulses.size()) && !pr.overlayT.empty(), "the overlay has the pulses");

    // stagger: 100, 130 us
    p.intra = IntraMod::None;
    p.priPattern = PriPattern::Stagger;
    p.stagger = {100e-6, 130e-6};
    const Source s2 = writeFile("stagger", generate(p, n), fs, p.fc);
    auto r2 = run(request(AnaKind::Pulses, s2, n));
    const auto& g = r2->pulse.priGroups;
    check(g.size() == 2 && near(g[0], 100e-6, 0.1e-6) && near(g[1], 130e-6, 0.1e-6),
          fmt("stagger: %.0f PRI groups (100 and 130 us)", (double)g.size()));

    // the same pulses through the channel filter at the pulse frequency
    AnaReq q = request(AnaKind::Pulses, s, n);
    q.reg.chanEnable = true;
    q.reg.chanOffset = 1e6;
    q.reg.chanBw = 3e6;
    auto r3 = run(q);
    check(r3->pulse.pulses.size() == 100, fmt("through the channel filter: %.0f pulses", (double)r3->pulse.pulses.size()));
    if (r3->pulse.pulses.size() > 1)
        check(near(r3->pulse.pulses[1].freqHz, p.fc + 1e6, 30e3), "through the channel filter: the absolute frequency");
}

void testCorrelation() {
    printf("correlation\n");
    const double fs = 1e6;
    WaveformParams p;
    p.mode = GenMode::Pulsed;
    p.rate = fs;
    p.offset = 0;
    p.pri = 1e-3;
    p.pw = 130e-6;  // Barker 13 at 10 us a chip
    p.intra = IntraMod::Barker;
    p.barkerLen = 13;
    p.startDelay = 100e-6;
    p.noise = true;
    p.snrDb = 20;
    const int64_t n = (int64_t)(fs * 0.02);  // 20 pulses
    const Source s = writeFile("barker", generate(p, n), fs, 0);
    // autocorrelation: the PRI
    AnaReq a = request(AnaKind::Correlation, s, n);
    auto ra = run(a);
    bool foundPri = false;
    for (const CorrPeak& k : ra->corr.peaks) foundPri |= near(k.x, 1e-3, 2e-6);
    check(foundPri, "autocorrelation has a peak at the PRI (1 ms)");
    // search: the first pulse as the template
    AnaReq q = request(AnaKind::Correlation, s, n);
    q.corr.search = true;
    q.corr.tmplS0 = 100;
    q.corr.tmplS1 = 100 + 130;
    q.corr.searchS0 = 0;
    q.corr.searchS1 = n;
    q.corr.threshold = 0.7;
    auto rq = run(q);
    const auto& h = rq->corr.peaks;
    check(h.size() == 20, fmt("search finds %.0f pulses (20)", (double)h.size()));
    bool times = true;
    for (size_t i = 0; i < h.size(); ++i) times &= near(h[i].x, 100e-6 + (double)i * 1e-3, 1.5e-6);
    check(times, "each hit is at the pulse start");
    check(!h.empty() && h[0].v > 0.95, fmt("the template's own hit scores %.3f", h.empty() ? 0 : h[0].v));
    // a template that is too long
    q.corr.tmplS1 = q.corr.tmplS0 + 200000;
    auto rl = run(q);
    check(!rl->corr.err.empty(), "a template over 131072 samples is refused");
}

void testSymbols() {
    printf("symbols\n");
    const double fs = 1e6, baud = 125e3;
    const int64_t n = 1 << 18;
    // 2-FSK, +-50 kHz, continuous phase, 8 samples a symbol
    cvec x((size_t)n);
    std::mt19937 rng(11);
    double ph = 0;
    int b = 0;
    for (int64_t k = 0; k < n; ++k) {
        if (k % 8 == 0) b = (int)(rng() & 1);
        ph += 2 * M_PI * (b ? 50e3 : -50e3) / fs;
        x[k] = std::complex<float>(std::polar(0.5, ph));
    }
    const Source s = writeFile("fsk", x, fs, 0);
    AnaReq q = request(AnaKind::Symbols, s, n);
    q.sym.method = (int)SymMethod::Transitions;
    q.sym.trace = (int)SymTrace::FM;
    auto r = run(q);
    const SymbolRes& sy = r->sym;
    check(near(sy.estRate, baud, 50), fmt("2-FSK symbol rate %.1f Bd (125000)", sy.estRate));
    double ph0 = std::fmod(sy.estT0 * baud, 1.0);
    if (ph0 < 0) ph0 += 1;
    // the symbols are samples 8 k to 8 k + 7: the centers are at 8 k + 3.5
    check(std::abs(ph0 - 3.5 / 8) < 0.04, fmt("symbol centers at %.3f of a symbol (0.4375)", ph0));
    double ok = 0;
    for (double v : sy.symV) ok += std::abs(std::abs(v) - 50e3) < 5e3;
    check(ok > 0.98 * (double)sy.symV.size(), fmt("FM at the symbol centers is +-50 kHz (%.1f %%)", 100 * ok / std::max<size_t>(1, sy.symV.size())));
    double eye = 0;
    for (float v : sy.eye) eye += v;
    check(sy.eyeW > 0 && eye > 0, "the eye has data");

    // QPSK on a 7 kHz offset: x^4 shows 4 x 7 kHz
    const Source sq = writeFile("qpsk2", qpsk(n, fs, 7e3, baud), fs, 0);
    AnaReq q2 = request(AnaKind::Symbols, sq, n);
    q2.sym.power = 4;
    auto r2 = run(q2);
    check(near(r2->sym.powCarrierHz, 7e3, 10), fmt("x^4 carrier %.1f Hz (7000)", r2->sym.powCarrierHz));
    check(r2->sym.powPeakDb > 20, fmt("the x^4 line is %.1f dB over the median", r2->sym.powPeakDb));
    check(near(r2->sym.estRate, baud, 50), fmt("QPSK symbol rate %.1f Bd", r2->sym.estRate));
}

void testCyclo() {
    printf("cyclostationary\n");
    const double fs = 1e6, baud = 125e3;
    const int64_t n = 1 << 17;
    // BPSK with rectangular symbols has cyclic features at multiples of the symbol rate
    std::mt19937 rng(9);
    cvec x((size_t)n);
    int b = 0;
    std::normal_distribution<float> g(0, 0.05f);
    for (int64_t k = 0; k < n; ++k) {
        if (k % 8 == 0) b = (int)(rng() & 1);
        x[k] = {(b ? 0.5f : -0.5f) + g(rng), g(rng)};
    }
    const Source s = writeFile("bpsk", x, fs, 0);
    AnaReq q = request(AnaKind::Cyclo, s, n);
    q.cyclo.np = 64;
    q.cyclo.maxP = 512;
    auto r = run(q);
    const CycloRes& c = r->cyclo;
    check(c.na > 0 && c.nf > 0 && c.db.size() == (size_t)c.na * c.nf, "the SCD image has data");
    bool found = false;
    for (size_t i = 0; i < std::min<size_t>(3, c.peaks.size()); ++i) found |= near(c.peaks[i].x, baud, 2 * fs / (c.l * c.p));
    check(found, fmt("a strong cyclic feature at the symbol rate (strongest at %.0f Hz)", c.peaks.empty() ? 0 : c.peaks[0].x));
    AnaReq qs = request(AnaKind::Cyclo, s, 100);
    auto rs = run(qs);
    check(!rs->err.empty(), "a region that is too short is refused");
}

void testDemod() {
    printf("digital demodulation\n");
    const double fs = 1e6, baud = 125e3;
    const int64_t n = 1 << 17;
    // 2-FSK with known bits
    std::mt19937 rng(21);
    std::vector<int> bits;
    cvec x((size_t)n);
    double ph = 0;
    int b = 0;
    for (int64_t k = 0; k < n; ++k) {
        if (k % 8 == 0) {
            b = (int)(rng() & 1);
            bits.push_back(b);
        }
        ph += 2 * M_PI * (b ? 40e3 : -40e3) / fs;
        x[k] = std::complex<float>(std::polar(0.5, ph));
    }
    const Source s = writeFile("fsk_bits", x, fs, 0);
    AnaReq q = request(AnaKind::Demod, s, n);
    q.digital.mode = (int)DemodMode::FSK;
    auto r = run(q);
    const DigitalRes& d = r->digital;
    check(near(d.rate, baud, 50), fmt("2-FSK rate %.1f Bd", d.rate));
    // align: the best match of the decoded bits in the sent bits (offset 0 to 3)
    auto match = [](const std::vector<uint8_t>& got, const std::vector<int>& sent, int bps) {
        double best = 0;
        for (int off = -4 * bps; off <= 4 * bps; ++off) {
            int64_t same = 0, cnt = 0;
            for (size_t i = 0; i < got.size(); ++i) {
                const int64_t j = (int64_t)i + off;
                if (j < 0 || j >= (int64_t)sent.size()) continue;
                same += got[i] == sent[(size_t)j];
                ++cnt;
            }
            if (cnt > 100) best = std::max(best, (double)same / (double)cnt);
        }
        return best;
    };
    const double m = match(d.bits, bits, 1);
    check(m > 0.999, fmt("2-FSK bits match %.4f", m));

    // QPSK on a carrier offset: the differential bits do not depend on the phase ambiguity
    std::vector<int> syms;
    const Source sq = writeFile("qpsk_bits", qpsk(n, fs, 3e3, baud, &syms, 33), fs, 0);
    AnaReq q2 = request(AnaKind::Demod, sq, n);
    q2.digital.mode = (int)DemodMode::QPSK;
    q2.digital.differential = true;
    auto r2 = run(q2);
    std::vector<int> dbits;
    static const int gray[4][2] = {{0, 0}, {0, 1}, {1, 1}, {1, 0}};
    for (size_t k = 1; k < syms.size(); ++k) {
        const int dq = (syms[k] - syms[k - 1] + 4) % 4;
        dbits.push_back(gray[dq][0]);
        dbits.push_back(gray[dq][1]);
    }
    const double m2 = match(r2->digital.bits, dbits, 2);
    check(near(r2->digital.carrierHz, 3e3, 10), fmt("QPSK carrier %.1f Hz (3000)", r2->digital.carrierHz));
    check(m2 > 0.999, fmt("differential QPSK bits match %.4f", m2));

    // OOK
    std::vector<int> ob;
    cvec xo((size_t)n);
    std::normal_distribution<float> g(0, 0.01f);
    for (int64_t k = 0; k < n; ++k) {
        if (k % 10 == 0) ob.push_back((int)(rng() & 1));
        xo[k] = {(ob.back() ? 0.5f : 0.f) + g(rng), g(rng)};
    }
    const Source so = writeFile("ook", xo, fs, 0);
    AnaReq q3 = request(AnaKind::Demod, so, n);
    q3.digital.mode = (int)DemodMode::OOK;
    auto r3 = run(q3);
    check(near(r3->digital.rate, 100e3, 50), fmt("OOK rate %.1f Bd (100000)", r3->digital.rate));
    check(match(r3->digital.bits, ob, 1) > 0.999, fmt("OOK bits match %.4f", match(r3->digital.bits, ob, 1)));
}

// The error vector magnitude (issue #149).
void testEvm() {
    printf("EVM\n");
    // By hand: three symbols on their ideal points, one 10 % too far out, one turned by 0.1 rad.
    {
        const double s = 2 * M_SQRT1_2;
        std::vector<float> i = {(float)s, (float)-s, (float)-s}, q = {(float)s, (float)s, (float)-s};
        SymbolError e = symbolError(i, q, 2);
        check(near(e.scale, 2, 1e-6) && e.evmRms < 1e-6 && !e.unsure, "symbols on the ideal points: no error");
        i.assign(1000, (float)s);
        q.assign(1000, (float)s);
        i[500] = q[500] = (float)(1.1 * s);
        i[600] = (float)(2 * std::cos(M_PI / 4 + 0.1));
        q[600] = (float)(2 * std::sin(M_PI / 4 + 0.1));
        e = symbolError(i, q, 2);
        check(near(e.mag[500], 0.1, 2e-3) && near(e.ph[500], 0, 1e-5) && near(e.evm[500], 0.1, 2e-3), fmt("10 %% too far out: %.4f", e.mag[500]));
        check(near(e.ph[600], 0.1, 1e-5) && near(e.mag[600], 0, 2e-3) && near(e.evm[600], 0.1, 2e-3), fmt("turned by 0.1 rad: %.4f", e.ph[600]));
        check(symbolError({}, {}, 2).evm.empty(), "no symbols: empty");
    }
    const double fs = 1e6, baud = 200e3;  // 5 samples in a symbol: the center is on a sample
    const int64_t n = 1 << 18;
    auto demod = [&](const char* name, const cvec& x, DemodMode mode, double rate) {
        AnaReq q = request(AnaKind::Demod, writeFile(name, x, fs, 0), (int64_t)x.size());
        q.digital.mode = (int)mode;
        q.digital.rate = rate;
        return run(q);
    };
    auto noise = [](cvec& x, double snrDb, double amp) {
        std::mt19937 rng(4);
        std::normal_distribution<float> g(0.f, (float)(amp * std::pow(10, -snrDb / 20) * M_SQRT1_2));
        for (auto& v : x) v += std::complex<float>(g(rng), g(rng));
    };
    for (const double snr : {30.0, 20.0, 14.0}) {
        cvec x = qpsk(n, fs, 3e3, baud);
        noise(x, snr, 0.5);
        const auto r = demod(("evm" + std::to_string((int)snr)).c_str(), x, DemodMode::QPSK, baud);
        const SymbolError& e = r->digital.error;
        check(near(e.evmDb(), -snr, 0.7) && !e.unsure, fmt("QPSK at an SNR of %.0f dB: EVM %.2f dB", snr, e.evmDb()));
        // half of the noise is radial, half of it is tangential
        check(near(e.magRms, e.evmRms * M_SQRT1_2, 0.08 * e.evmRms) && near(e.phRms, e.evmRms * M_SQRT1_2, 0.08 * e.evmRms),
              fmt("the magnitude and the phase error: %.2f %%, %.2f deg", 100 * e.magRms, e.phRms * 180 / M_PI));
    }
    {
        cvec x = qpsk(n, fs, 0, baud);
        noise(x, 4, 0.5);
        check(demod("evm4", x, DemodMode::QPSK, baud)->digital.error.unsure, "an SNR of 4 dB: the decisions are not sure");
    }
    {
        // BPSK from the QPSK generator: the square of it is a BPSK signal
        cvec x = qpsk(n, fs, 1e3, baud);
        for (auto& v : x) v = v * v * 2.f;
        noise(x, 20, 0.5);
        const auto r = demod("evmb", x, DemodMode::BPSK, baud);
        check(near(r->digital.error.evmDb(), -20, 0.7), fmt("BPSK at an SNR of 20 dB: EVM %.2f dB", r->digital.error.evmDb()));
    }
    {
        // A phase modulation of 5 degrees peak, 50 periods in each block of the carrier recovery.
        cvec x = qpsk(n, fs, 0, baud);
        for (int64_t k = 0; k < n; ++k) x[(size_t)k] *= std::complex<float>(std::polar(1.0, 5 * M_PI / 180 * std::sin(2 * M_PI * 39e3 * (double)k / fs)));
        const auto r = demod("evmp", x, DemodMode::QPSK, baud);
        const SymbolError& e = r->digital.error;
        check(near(e.phRms * 180 / M_PI, 5 * M_SQRT1_2, 0.25) && e.magRms < 0.01,
              fmt("a phase error of 3.54 deg RMS: %.2f deg, magnitude %.2f %%", e.phRms * 180 / M_PI, 100 * e.magRms));
    }
    {
        // Interference for 0.5 ms at 0.1 s: the errors are there, and only there.
        cvec x = qpsk(n, fs, 0, baud);
        for (int64_t k = 100'000; k < 100'500; ++k) x[(size_t)k] += std::complex<float>(std::polar(0.15, 2 * M_PI * 30e3 * (double)k / fs));
        const auto r = demod("evmi", x, DemodMode::QPSK, baud);
        const DigitalRes& d = r->digital;
        double in = 0, out = 0;
        int64_t ni = 0, no = 0;
        for (size_t k = 0; k < d.symT.size(); ++k) {
            const bool inside = d.symT[k] > 0.1 && d.symT[k] < 0.1005;
            (inside ? in : out) += d.error.evm[k];
            ++(inside ? ni : no);
        }
        check(d.symT[d.error.peakAt] > 0.1 && d.symT[d.error.peakAt] < 0.1005, fmt("interference at 0.1 s: the worst symbol is at %.5f s", d.symT[d.error.peakAt]));
        check(near(in / (double)ni, 0.3, 0.05) && out / (double)no < 0.02, fmt("EVM %.1f %% in it, %.2f %% out of it", 100 * in / (double)ni, 100 * out / (double)no));
        AnaReq q = r->req;
        std::string err;
        check(anaSetOptions(q, "table=1", err), "the option " + err);
        const auto t = run(q);
        const std::string csv = analysisReport(*t), js = analysisReportJson(*t);
        check(csv.find("# evm_rms_pct=") != std::string::npos && csv.find("time_s,i,q,evm_pct") != std::string::npos &&
                  js.find("\"evm_rms_pct\"") != std::string::npos && js.find("\"phase_error_deg\"") != std::string::npos,
              "the reports have the EVM and the table");
        check(analysisReport(*r).find("time_s,i,q") == std::string::npos, "no table when it is not asked for");
    }
    {
        // A filtered signal (raised cosine, 0.35) with 4 samples in a symbol, whose centers are
        // between the samples: the interpolation must not add an error.
        std::mt19937 rng(8);
        const int sps = 4, ns = 20000;
        cvec sy((size_t)ns), x((size_t)ns * sps);
        for (auto& v : sy) v = std::complex<float>(std::polar(0.5, M_PI / 4 + M_PI / 2 * (double)(rng() % 4)));
        for (int64_t k = 0; k < (int64_t)x.size(); ++k) {
            std::complex<double> s = 0;
            const double at = ((double)k - 1.5) / sps;
            for (int m = (int)std::floor(at) - 12; m <= (int)std::floor(at) + 13; ++m) {
                if (m < 0 || m >= ns) continue;
                const double u = at - m, c = 1 - 4 * 0.35 * 0.35 * u * u;
                const double sinc = std::abs(u) < 1e-9 ? 1 : std::sin(M_PI * u) / (M_PI * u);
                s += std::complex<double>(sy[(size_t)m]) * sinc * (std::abs(c) < 1e-9 ? M_PI / 4 : std::cos(M_PI * 0.35 * u) / c);
            }
            x[(size_t)k] = std::complex<float>(s);
        }
        AnaReq q = request(AnaKind::Demod, writeFile("evmrc", x, fs, 0), (int64_t)x.size());
        q.digital.mode = (int)DemodMode::QPSK;
        const auto r = run(q);
        check(near(r->digital.rate, fs / sps, 5), fmt("a filtered signal: %.1f Bd (250000)", r->digital.rate));
        check(r->digital.error.evmRms < 0.03, fmt("its EVM %.2f %% (under 3 %%)", 100 * r->digital.error.evmRms));
    }
}

// Phase noise (issue #150).
// The bit raster (issue #151): the repeat length, the patterns and the rows.
void testBitRaster() {
    printf("bit raster\n");
    // Frames of 96 bits: a preamble of 16 (1010...), the sync word 0x2dd4, a
    // counter of 8 bits, and 56 random bits.
    const int frame = 96;
    std::mt19937 rng(151);
    std::vector<uint8_t> sync;
    check(parseBitPattern("0x2dd4", sync) && sync.size() == 16 && sync[2] == 1 && sync[3] == 0, "the pattern 0x2dd4");
    auto frames = [&](int count) {
        std::vector<uint8_t> b;
        for (int f = 0; f < count; ++f) {
            for (int k = 0; k < 16; ++k) b.push_back((uint8_t)(1 - k % 2));
            b.insert(b.end(), sync.begin(), sync.end());
            for (int k = 7; k >= 0; --k) b.push_back((uint8_t)(f >> k & 1));
            for (int k = 0; k < 56; ++k) b.push_back((uint8_t)(rng() & 1));
        }
        return b;
    };
    const std::vector<uint8_t> bits = frames(3000);
    const auto t0 = std::chrono::steady_clock::now();
    const std::vector<BitPeriod> per = bitPeriods(bits, 8, 4096, 8);
    const double ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
    check(!per.empty() && per[0].len == frame, fmt("the repeat length: %.0f bits (96)", per.empty() ? 0 : per[0].len));
    // 32 of 96 bits are the same in each frame, and the counter's upper bits most of the time
    check(!per.empty() && per[0].score > 0.33 && per[0].score < 0.5, fmt("its score %.3f", per.empty() ? 0 : per[0].score));
    bool multiples = false;
    for (const BitPeriod& p : per) multiples = multiples || (p.len != frame && p.len % frame == 0);
    check(!multiples, "no multiple of 96 in the list");
    check(ms < 1000, fmt("%.0f bits in %.0f ms", (double)bits.size(), ms));
    std::vector<uint8_t> noise(200000);
    for (auto& b : noise) b = (uint8_t)(rng() & 1);
    check(bitPeriods(noise, 8, 4096, 8).empty(), "random bits: no repeat length");
    check(bitPeriods(std::vector<uint8_t>(5000, 1), 8, 4096, 8).empty(), "constant bits: no repeat length");

    // patterns
    std::vector<uint8_t> pat;
    check(parseBitPattern(" 01 10_1", pat) && pat == std::vector<uint8_t>{0, 1, 1, 0, 1}, "the pattern ' 01 10_1'");
    check(!parseBitPattern("012", pat) && !parseBitPattern("0xg", pat), "bad patterns are refused");
    const std::vector<size_t> hits = findBits(bits, sync, false, 100000);
    size_t aligned = 0;
    for (size_t h : hits) aligned += h % frame == 16;
    check(aligned == 3000 && hits.size() < 3010, fmt("the sync word: %.0f at the frame starts, %.0f in all", (double)aligned, (double)hits.size()));
    std::vector<uint8_t> inv(bits);
    for (auto& b : inv) b ^= 1;
    check(findBits(inv, sync, true, 100000) == hits, "the inverted bits with invert: the same hits");
    check(findBits(bits, sync, false, 5).size() == 5, "at most maxHits");

    // rows
    auto same = [](const std::vector<BitRow>& a, std::vector<BitRow> b) {
        if (a.size() != b.size()) return false;
        for (size_t i = 0; i < a.size(); ++i)
            if (a[i].start != b[i].start || a[i].end != b[i].end) return false;
        return true;
    };
    check(same(bitRows(20, 8, 3, nullptr), {{-5, 3}, {3, 11}, {11, 19}, {19, 20}}), "rows of 8 from bit 3");
    check(same(bitRows(20, 8, -3, nullptr), {{-3, 5}, {5, 13}, {13, 20}}), "rows of 8 from bit -3");
    const std::vector<size_t> st{5, 9, 30};
    check(same(bitRows(36, 8, -1, &st), {{4, 8}, {8, 16}, {29, 36}}), "rows at each start, 1 bit before it");
    check(bitRows(36, 0, 0, nullptr).empty() && bitRows(0, 8, 0, nullptr).empty(), "no rows for width 0 or no bits");

    // Through the demodulator: 2-FSK, 8 samples a symbol, frames of 96 bits.
    const double fs = 1e6;
    const std::vector<uint8_t> fb = frames(200);
    cvec x(fb.size() * 8);
    double ph = 0;
    for (size_t k = 0; k < x.size(); ++k) {
        ph += 2 * M_PI * (fb[k / 8] ? 40e3 : -40e3) / fs;
        x[k] = std::complex<float>(std::polar(0.5, ph));
    }
    AnaReq q = request(AnaKind::Demod, writeFile("fsk_frames", x, fs, 0), (int64_t)x.size());
    q.digital.mode = (int)DemodMode::FSK;
    const auto r = run(q);
    const std::vector<BitPeriod>& dp = r->digital.periods;
    check(!dp.empty() && dp[0].len == frame, fmt("2-FSK frames: the repeat length %.0f bits (96)", dp.empty() ? 0 : dp[0].len));
    const std::string rep = analysisReport(*r), js = analysisReportJson(*r);
    check(rep.find("# repeats (bits:score) 96:") != std::string::npos, "the report gives the repeat length");
    check(js.find("\"repeats\": [\n      {\"bits\": 96, \"score\": ") != std::string::npos, "the JSON gives the repeat length");
}

// The range-Doppler map (issue #152): a coherent pulse train with two echoes.
void testRangeDoppler() {
    printf("range-Doppler map\n");
    const double fs = 10e6, fc = 1e9;
    const int pri = 1000, width = 20, first = 300;  // samples
    struct Echo {
        int delay;  // samples
        double db, hz;
    };
    const Echo echoes[] = {{0, 0, 0}, {200, -20, 1250}, {473, -30, -3125}};
    // pulses: the sample of each pulse start; skip: no pulse k
    auto train = [&](const std::vector<int64_t>& starts) {
        cvec x((size_t)(starts.back() + 2 * pri));
        std::mt19937 rng(152);
        std::normal_distribution<float> g(0.f, 0.002f);
        for (auto& v : x) v = {g(rng), g(rng)};
        for (int64_t s0 : starts)
            for (const Echo& e : echoes)
                for (int i = 0; i < width; ++i) {
                    const int64_t k = s0 + e.delay + i;
                    x[(size_t)k] += std::complex<float>(std::polar(0.5 * std::pow(10, e.db / 20), 2 * M_PI * e.hz * (double)k / fs));
                }
        return x;
    };
    std::vector<int64_t> starts;
    for (int k = 0; k < 64; ++k) starts.push_back(first + (int64_t)k * pri);
    const cvec x = train(starts);
    const Source src = writeFile("rd", x, fs, fc);
    auto map = [&](const Source& s, int64_t n, const std::function<void(RangeDopplerParams&)>& set) {
        AnaReq q = request(AnaKind::RangeDoppler, s, n);
        if (set) set(q.rdop);
        return run(q);
    };
    auto nearest = [](const RangeDopplerRes& d, double delay, double hz) -> const RdPoint* {
        const RdPoint* b = nullptr;
        for (const RdPoint& p : d.points)
            if (std::abs(p.delayS - delay) < 1e-6 && std::abs(p.dopplerHz - hz) < 200 && (!b || p.db > b->db)) b = &p;
        return b;
    };
    auto checkEchoes = [&](const char* what, const RangeDopplerRes& d, bool zero, double dbTol, double delayTol) {
        for (const Echo& e : echoes) {
            if (e.delay == 0 && !zero) continue;
            const RdPoint* p = nearest(d, e.delay / fs, e.hz);
            char b[200];
            if (!p) {
                snprintf(b, sizeof b, "%s: a point at %.1f us, %.0f Hz", what, e.delay / fs * 1e6, e.hz);
                check(false, b);
                continue;
            }
            snprintf(b, sizeof b, "%s: %.3f us (%.1f), %.1f Hz (%.0f), %.2f dB (%.0f)", what, p->delayS * 1e6, e.delay / fs * 1e6,
                     p->dopplerHz, e.hz, p->db, e.db);
            check(std::abs(p->delayS - e.delay / fs) < delayTol && std::abs(p->dopplerHz - e.hz) < 10 &&
                      std::abs(p->db - e.db) < dbTol,
                  b);
        }
    };
    {
        const auto r = map(src, (int64_t)x.size(), nullptr);
        const RangeDopplerRes& d = r->rdop;
        check(r->err.empty() && d.pulses == 64, fmt("64 pulses (%.0f), no error", d.pulses));
        // 64 direct pulses and their echoes (the echo at -20 dB is over the threshold)
        check(d.pulsesFound > 64 && d.weaker == d.pulsesFound - 64 && d.warn.empty(),
              fmt("%.0f pulses found: the %.0f weak ones are not used", d.pulsesFound, d.weaker));
        check(near(d.pri, pri / fs, 1e-10) && near(d.prf, fs / pri, 1e-3), fmt("PRI %.6f us, PRF %.3f Hz", d.pri * 1e6, d.prf));
        checkEchoes("mean reference", d, true, 0.5, 0.05e-6);
        check(d.points.size() == 3, fmt("3 points (%.0f)", (double)d.points.size()));
        const RdPoint* p = nearest(d, 200 / fs, 1250);
        check(p && near(p->rangeM, kLightSpeed * 20e-6 / 2, 8) && near(p->speedMps, 1250 * kLightSpeed / (2 * fc), 0.5),
              fmt("the echo at 20 us: %.1f m, %.2f m/s", p ? p->rangeM : 0, p ? p->speedMps : 0));
        check(near(d.floorDb, -76, 6), fmt("the floor %.1f dB", d.floorDb));
        const std::string csv = analysisReport(*r), js = analysisReportJson(*r);
        check(csv.find("\ndelay_s,range_m,doppler_hz,speed_mps,db\n") != std::string::npos &&
                  csv.find("# pulses=64 of " + std::to_string(d.pulsesFound) + " pri_s=") != std::string::npos,
              "the text report");
        check(js.find("\"points\": [\n      {\"delay_s\": ") != std::string::npos &&
                  js.find("\"unambiguous_range_m\": ") != std::string::npos,
              "the JSON report");
    }
    {
        const auto r = map(src, (int64_t)x.size(), [](RangeDopplerParams& p) { p.removeZero = true; });
        checkEchoes("zero Doppler removed", r->rdop, false, 0.5, 0.05e-6);
        bool zero = false;
        for (const RdPoint& p : r->rdop.points) zero = zero || (std::abs(p.dopplerHz) < 100 && p.db > -50);
        check(!zero, "zero Doppler removed: no point at 0 Hz over -50 dB");
    }
    {
        const auto r = map(src, (int64_t)x.size(), [](RangeDopplerParams& p) {
            p.reference = (int)RdRef::Pulse;
            p.refPulse = 7;
        });
        checkEchoes("pulse 7 as the reference", r->rdop, true, 0.5, 0.05e-6);
    }
    {
        const auto r = map(src, (int64_t)x.size(), [&](RangeDopplerParams& p) {
            p.reference = (int)RdRef::Template;
            p.tmplS0 = first + 5 * pri;
            p.tmplS1 = first + 5 * pri + width;
        });
        // the template starts half a sample after the 50 % edge, which is delay 0
        checkEchoes("a template", r->rdop, true, 0.5, 0.1e-6);
    }
    {
        const auto r = map(src, (int64_t)x.size(), [](RangeDopplerParams& p) { p.pulses = 16; });
        check(r->rdop.pulses == 16 && near(r->rdop.dopplerStep, fs / pri / 64, 1e-3),
              fmt("16 pulses: Doppler step %.2f Hz (64 bins at least)", r->rdop.dopplerStep));
        checkEchoes("16 pulses", r->rdop, true, 0.8, 0.05e-6);
    }
    // refusals
    auto refused = [&](const char* name, const std::vector<int64_t>& st, const char* want,
                       const std::function<void(RangeDopplerParams&)>& set = nullptr) {
        const cvec y = train(st);
        const auto r = map(writeFile(name, y, fs, fc), (int64_t)y.size(), set);
        check(r->err.find(want) != std::string::npos, std::string(name) + ": " + (r->err.empty() ? "no error" : r->err));
    };
    std::vector<int64_t> stag;
    for (int k = 0; k < 40; ++k) stag.push_back(first + (int64_t)(k / 2) * 2200 + (k % 2) * 1000);
    refused("stagger", stag, "not fixed");
    std::vector<int64_t> miss = starts;
    miss.erase(miss.begin() + 10);
    refused("missing", miss, "missing");
    refused("gap", starts, "gap at", [&](RangeDopplerParams& p) { p.gaps = {first + 20 * pri + 500}; });
    refused("three", {300, 1300, 2300}, "needs 4");
    std::vector<int64_t> jit = starts;
    jit[30] += 7;
    refused("jitter", jit, "fit a fixed PRI");
    SigmfAnnotation a;
    a.start = 1234;
    a.comment = "100 samples dropped: overflow";
    SigmfAnnotation b2;
    b2.start = 99;
    b2.comment = "a burst";
    check(recordingGaps({a, b2}) == std::vector<int64_t>{1234}, "the gaps of the annotations");
}

// The FFT gives the same bits on each thread (issue #140). On macOS, vDSP gives
// other low bits when its scratch is not 64-byte aligned, and each thread has its
// own scratch: a row of a waterfall then changed with the thread that made it.
// The alignment that malloc gave depended on the state of the heap, which a test
// cannot set; this test checks the result on threads with different histories.
void testFftSameOnEachThread() {
    printf("FFT on each thread\n");
    for (int n : {256, 512, 2048, 65536}) {
        std::mt19937 rng((unsigned)n);
        std::normal_distribution<float> g;
        std::vector<cf> in((size_t)n);
        for (auto& v : in) v = {g(rng), g(rng)};
        auto fft = getFFT(n);
        std::vector<cf> ref = in;
        fft->forward(ref.data());
        int differ = 0;
        std::vector<std::thread> th;
        std::vector<int> bad(16, 0);
        for (int t = 0; t < 16; ++t)
            th.emplace_back([&, t] {
                // other heap states before the thread's first FFT (its scratch is made then)
                std::vector<std::unique_ptr<char[]>> hold;
                for (int k = 0; k <= t; ++k) hold.emplace_back(new char[(size_t)(16 * k + 8)]);
                // a small FFT first: the scratch starts as a small block, and grows
                std::vector<cf> s8(8 << (t % 6));
                getFFT((int)s8.size())->forward(s8.data());
                std::vector<cf> x = in;
                fft->forward(x.data());
                bad[(size_t)t] = memcmp(x.data(), ref.data(), x.size() * sizeof(cf)) != 0;
            });
        for (auto& t : th) t.join();
        for (int b : bad) differ += b;
        check(differ == 0, fmt("an FFT of %.0f points: the same bits on 16 threads (%.0f differ)", n, differ));
    }
}

void testPhaseNoise() {
    printf("phase noise\n");
    const double fs = 1e6, fc = 100e6;
    const int64_t n = 1 << 22;
    {
        // The generator's random walk: L(f) = linewidth / (2 pi f^2).
        WaveformParams p;
        p.mode = GenMode::CW;
        p.rate = fs;
        p.fc = fc;
        p.offset = 12345.6;
        p.ampDb = -6;
        p.linewidth = 10;
        const auto r = run(request(AnaKind::PhaseNoise, writeFile("pnlw", generate(p, n), fs, fc), n));
        const PhaseNoiseRes& o = r->phase;
        check(near(o.carrierHz, fc + 12345.6, 30), fmt("carrier %.1f Hz from 100.0123456 MHz", o.carrierHz - fc - 12345.6));
        double worst = 0, mean = 0;
        int cnt = 0;
        for (size_t i = 0; i < o.f.size(); ++i) {
            if (o.f[i] < 100 || o.f[i] > 50e3) continue;
            const double d = o.l[i] - 10 * std::log10(10 / (2 * M_PI * o.f[i] * o.f[i]));
            worst = std::max(worst, std::abs(d));
            mean += d;
            ++cnt;
        }
        check(cnt > 45 && near(mean / cnt, 0, 0.3) && worst < 2, fmt("a 10 Hz linewidth, 100 Hz to 50 kHz: mean error %.2f dB, largest %.2f dB", mean / cnt, worst));
        for (const PhaseSpur& d : o.decades)
            if (d.f >= 999 && d.f <= 10001) check(near(d.dbc, 10 * std::log10(10 / (2 * M_PI * d.f * d.f)), 1), fmt("at %.0f Hz: %.2f dBc/Hz", d.f, d.dbc));
        check(o.spurs.empty(), fmt("no false spurs (%.0f)", (double)o.spurs.size()));
    }
    {
        // White phase noise of 0.02 rad, a phase modulation of 0.01 rad peak at 12.5 kHz
        // (-46.02 dBc) and one of 0.001 rad at 777 Hz (-66.02 dBc), and a drift of 50 Hz/s.
        std::mt19937 rng(12);
        std::normal_distribution<double> g(0, 0.02);
        cvec x((size_t)n);
        double sum = 0;
        for (int64_t k = 0; k < n; ++k) {
            const double t = (double)k / fs;
            const double ph = g(rng) + 0.01 * std::sin(2 * M_PI * 12.5e3 * t) + 0.001 * std::sin(2 * M_PI * 777 * t);
            sum += ph * ph;
            x[(size_t)k] = std::complex<float>(std::polar(0.5, ph + 2 * M_PI * (-40e3 * t + 25 * t * t)));
        }
        const double rms = std::sqrt(sum / (double)n);
        const Source s = writeFile("pnspur", x, fs, fc);
        AnaReq q = request(AnaKind::PhaseNoise, s, n);
        auto r = run(q);
        const PhaseNoiseRes& o = r->phase;
        check(near(o.driftHzS, 50, 0.1), fmt("drift %.3f Hz/s (50)", o.driftHzS));
        check(o.spurs.size() == 2, fmt("2 spurs (%.0f)", (double)o.spurs.size()));
        if (o.spurs.size() == 2) {
            check(near(o.spurs[0].f, 777, 0.5) && near(o.spurs[0].dbc, -66.02, 0.5), fmt("a spur at %.2f Hz, %.2f dBc (777, -66.02)", o.spurs[0].f, o.spurs[0].dbc));
            check(near(o.spurs[1].f, 12500, 5) && near(o.spurs[1].dbc, -46.02, 0.2), fmt("a spur at %.1f Hz, %.2f dBc (12500, -46.02)", o.spurs[1].f, o.spurs[1].dbc));
        }
        // White phase noise: L = sigma^2 / rate. The spurs are not in the curve.
        const double want = 10 * std::log10(0.02 * 0.02 / fs);
        double worst = 0;
        for (size_t i = 0; i < o.f.size(); ++i)
            if (o.f[i] > 300) worst = std::max(worst, std::abs(o.l[i] - want));
        check(worst < 1, fmt("white phase noise at %.2f dBc/Hz: largest error %.2f dB", want, worst));
        check(near(o.rmsRad, rms, 0.02 * rms), fmt("integrated phase error %.5f rad, in the time domain %.5f", o.rmsRad, rms));
        check(near(o.jitterS, rms / (2 * M_PI * (fc - 40e3)), 1e-12), fmt("jitter %.2f ps", o.jitterS * 1e12));
        check(o.warn.empty(), "no warning " + o.warn);
        std::string err;
        check(anaSetOptions(q, "offsets=10k:20k,per-decade=10", err), "the options " + err);
        r = run(q);
        check(near(r->phase.rmsRad, std::sqrt(0.02 * 0.02 * 2 * 10e3 / fs + 0.01 * 0.01 / 2), 2e-4), fmt("from 10 to 20 kHz: %.5f rad", r->phase.rmsRad));
        const std::string csv = analysisReport(*r), js = analysisReportJson(*r);
        check(csv.find("offset_hz,dbc_per_hz") != std::string::npos && csv.find("spur_offset_hz,dbc") != std::string::npos &&
                  js.find("\"phase_error_rms_deg\"") != std::string::npos && js.find("\"spurs\"") != std::string::npos,
              "the reports have the curve and the spurs");
        check(!anaSetOptions(q, "offsets=20k:10k", err), "offsets in the wrong order are refused");
        // In a channel: the same level, up to the edge of the channel.
        q = request(AnaKind::PhaseNoise, s, n);
        q.reg.chanEnable = true;
        q.reg.chanOffset = -40e3;
        q.reg.chanBw = 100e3;
        r = run(q);
        check(r->phase.fHi <= 50e3 && r->phase.spurs.size() == 2, fmt("in a 100 kHz channel: up to %.0f Hz", r->phase.fHi));
        for (const PhaseSpur& d : r->phase.decades)
            if (d.f > 900) check(near(d.dbc, want, 1), fmt("at %.0f Hz: %.2f dBc/Hz", d.f, d.dbc));
    }
    {
        const cvec q = qpsk(1 << 18, fs, 3e3, 125e3);
        check(!run(request(AnaKind::PhaseNoise, writeFile("pnq", q, fs, 0), 1 << 18))->phase.warn.empty(), "QPSK gives a warning");
        check(std::isnan(run(request(AnaKind::PhaseNoise, writeFile("pnq2", q, fs, -fc), 1 << 18))->phase.jitterS), "no jitter without a carrier frequency");
        const Source z = writeFile("pnz", cvec(4096), fs, 0);
        check(!run(request(AnaKind::PhaseNoise, z, 4096))->err.empty(), "no signal: an error");
        check(!run(request(AnaKind::PhaseNoise, z, 500))->err.empty(), "a short region: an error");
    }
}

void testCursors() {
    printf("symbol cursors\n");
    // 1 kBd, centers at 0.25 ms + k ms, a plot of 0 to 20 ms
    SymbolCursors c = symbolCursors(1000, 0.25e-3, 0, 20e-3);
    // centers at 1.25, 2.25 ... 19.25 ms (0.25 ms is in the left 2 %)
    check(c.xs.size() == 19 && near(c.s0, 1.25e-3, 1e-12), fmt("19 cursors, S0 at %.4f ms (1.25)", c.s0 * 1e3));
    check(c.n == 14 && near(c.handle, c.s0 + 14e-3, 1e-12), fmt("the handle is %.0f symbols after S0 (14)", c.n));
    check(near(rateFromHandle(c.s0, c.s0 + 14e-3 * 1.01, c.n), 1000 / 1.01, 1e-6), "dragging the handle 1 % out lowers the rate 1 %");
    check(rateFromHandle(c.s0, c.s0 - 1e-3, c.n) == 0, "a handle before S0 gives no rate");
    check(symbolCursors(1e6, 0, 0, 1).xs.empty(), "too many cursors in view: none");
    check(symbolCursors(0, 0, 0, 1).xs.empty() && symbolCursors(1000, NAN, 0, 1).xs.empty(), "no rate or no time: none");
    // the cursors follow t0 at any offset, also far into the file
    c = symbolCursors(9600, 3600.0 + 0.3 / 9600, 3600.0, 3600.01);
    bool on = !c.xs.empty();
    for (double x : c.xs) on &= std::abs(std::remainder((x - 3600.0) * 9600 - 0.3, 1.0)) < 1e-6;
    check(on, "an hour into the file, each cursor is on a symbol center");
}

void testReport() {
    printf("report\n");
    const double fs = 1e6;
    const int64_t n = 1 << 16;
    cvec x((size_t)n, {0.5f, 0.f});
    const Source s = writeFile("dc", x, fs, 0);
    for (int k = 0; k < kAnaKinds; ++k) {
        AnaKind kind;
        check(anaKindFromName(anaKindName((AnaKind)k), kind) && kind == (AnaKind)k,
              std::string("name ") + anaKindName((AnaKind)k));
        auto r = run(request((AnaKind)k, s, n));
        const std::string t = analysisReport(*r);
        check(t.rfind(std::string("# wvt analysis: ") + anaKindName((AnaKind)k), 0) == 0, "report starts with its header");
    }
    AnaKind kind;
    check(!anaKindFromName("nothing", kind), "an unknown name is refused");
    // a cancelled job returns nothing
    AnaReq q = request(AnaKind::Spectrum, s, n);
    check(computeAnalysis(q, [] { return true; }) == nullptr, "a cancelled analysis returns nothing");
}

}  // namespace

void testDetect() {
    printf("detection\n");
    // Noise of -50 dBFS, a tone at +200 kHz all the time, a 40 kHz band at
    // -150 kHz from 0.2 to 0.5 s, and a 10 ms tone at +350 kHz at 0.7 s.
    const double fs = 1e6, fc = 100e6;
    const int64_t n = 1 << 20;
    cvec x((size_t)n);
    std::mt19937 rng(11);
    std::normal_distribution<double> g(0, std::sqrt(0.5e-5));
    std::uniform_real_distribution<double> ph(0, 2 * M_PI);
    std::vector<double> phases(41);
    for (auto& v : phases) v = ph(rng);
    auto gate = [&](double t, double a, double b) {  // 1 in [a, b), with 1 ms raised-cosine edges
        const double r = 1e-3;
        if (t < a - r || t >= b + r) return 0.0;
        if (t < a) return 0.5 - 0.5 * std::cos(M_PI * (t - a + r) / r);
        if (t >= b) return 0.5 + 0.5 * std::cos(M_PI * (t - b) / r);
        return 1.0;
    };
    for (int64_t k = 0; k < n; ++k) {
        const double t = k / fs;
        std::complex<double> v(g(rng), g(rng));
        v += std::polar(0.1, 2 * M_PI * 200e3 * t);
        const double gb = gate(t, 0.2, 0.5);
        if (gb > 0)
            for (int i = 0; i < 41; ++i) v += gb * std::polar(0.003, 2 * M_PI * (-150e3 + (i - 20) * 1e3) * t + phases[i]);
        const double gc = gate(t, 0.7, 0.71);
        if (gc > 0) v += gc * std::polar(0.03, 2 * M_PI * 350e3 * t);
        if (t >= 0.75 && t < 0.95) {  // a chirp from -450 to +450 kHz that crosses the tone
            const double u = t - 0.75;
            v += std::polar(0.01, 2 * M_PI * (-450e3 * u + 0.5 * 4.5e6 * u * u));
        }
        x[k] = std::complex<float>(v);
    }
    const Source s = writeFile("detect", x, fs, fc);
    AnaReq q = request(AnaKind::Detect, s, n);
    auto r = run(q);
    const DetectRes& d = r->detect;
    const double noise = 10 * std::log10(1e-5 * windowEnbw(q.detect.window, q.detect.nfft) / q.detect.nfft);
    check(near(d.noiseDb, noise, 1.0), fmt("noise floor %.2f dBFS in a bin (%.2f)", d.noiseDb, noise));
    // The chirp is cut where it crosses the tone; the tone is one signal.
    size_t others = 0, chirp = 0;
    for (const Detection& u : d.sig) (u.t0 >= 0.74 && u.t1 <= 0.96 && u.bw() > 50e3 ? chirp : others)++;
    check(others == 3, fmt("%.0f signals and the pieces of the chirp (3)", (double)others));
    check(chirp >= 1 && chirp <= 3, fmt("the chirp in %.0f pieces (1 to 3)", (double)chirp));
    const Detection* tone = nullptr;
    const Detection* band = nullptr;
    const Detection* burst = nullptr;
    for (const Detection& u : d.sig) {
        if (near(u.fCenter, fc + 200e3, 2e3)) tone = &u;
        if (near(u.fCenter, fc - 150e3, 3e3)) band = &u;
        if (near(u.fCenter, fc + 350e3, 2e3)) burst = &u;
    }
    check(tone && tone->t0 < 0.005 && tone->t1 > n / fs - 0.005 && tone->bw() < 12e3,
          tone ? fmt("the tone: %.4f to %.4f s", tone->t0, tone->t1) + fmt(", %.0f Hz wide", tone->bw()) : "the tone");
    if (tone) check(near(tone->powerDb, -20, 1.0), fmt("the tone's power %.2f dBFS (-20)", tone->powerDb));
    check(band && near(band->t0, 0.2, 0.005) && near(band->t1, 0.5, 0.005) && near(band->bw(), 44e3, 8e3),
          band ? fmt("the band: %.4f to %.4f s", band->t0, band->t1) + fmt(", %.0f Hz wide (about 44 kHz)", band->bw())
               : "the band");
    check(burst && near(burst->t0, 0.7, 0.004) && near(burst->duration(), 0.01, 0.006),
          burst ? fmt("the burst: at %.4f s, %.4f s long (0.7, 0.01)", burst->t0, burst->duration()) : "the burst");
    check(d.imgW > 0 && d.imgH > 0 && d.img.size() == (size_t)d.imgW * d.imgH, "the spectrogram picture");

    // A minimum duration leaves the burst out
    q.detect.minDurS = 0.05;
    {
        auto rm = run(q);
        bool burstOut = true;
        for (const Detection& u : rm->detect.sig) burstOut &= !near(u.fCenter, fc + 350e3, 2e3);
        check(burstOut, "a minimum duration of 50 ms leaves out the burst");
    }
    q.detect.minDurS = 0;

    // Through the channel filter at the tone: only the tone, in the passband
    q.reg.chanEnable = true;
    q.reg.chanOffset = 200e3;
    q.reg.chanBw = 100e3;
    auto rc = run(q);
    size_t inChan = 0;
    bool toneOk = false;
    for (const Detection& u : rc->detect.sig) {
        if (u.t0 >= 0.74 && u.t1 <= 0.96) continue;  // the chirp, where it passes
        ++inChan;
        toneOk = near(u.fCenter, fc + 200e3, 1e3);
    }
    check(inChan == 1 && toneOk, fmt("through the channel filter: %.0f signal besides the chirp (1, the tone)", (double)inChan));

    // The report
    const std::string rep = analysisReport(*r);
    check(rep.find("start_s,stop_s,duration_s,center_hz") != std::string::npos, "the report has the table");
}

// From a detection to the other kinds (issue #121): a pulse train and an FSK
// burst on two frequencies. Each one is analyzed alone in the region of its
// detection.
void testDetectThen() {
    printf("from a detection to the other kinds\n");
    const double fs = 2e6, fc = 50e6;
    const int64_t n = 2'000'000;
    cvec x((size_t)n);
    std::mt19937 rng(11);
    std::normal_distribution<float> g(0.f, 0.001f);
    const double tp = 2 * M_PI;
    std::vector<uint8_t> sent;
    double ph = 0;
    for (int64_t i = 0; i < n; ++i) {
        const double t = (double)i / fs;
        std::complex<double> s(0, 0);
        // 20 pulses of 1 ms, 2.5 ms apart, from 0.1 s, at -500 kHz
        if (t >= 0.1 && t < 0.1 + 20 * 2.5e-3 && std::fmod(t - 0.1, 2.5e-3) < 1e-3) s += std::polar(0.1, tp * -500e3 * t);
        // FSK at 10 kBd, +/-20 kHz, 0.3 s to 0.4 s, at +400 kHz
        if (t >= 0.3 && t < 0.4) {
            const size_t k = (size_t)((t - 0.3) * 10e3);
            while (sent.size() <= k) sent.push_back((uint8_t)(rng() & 1));
            ph += tp * (400e3 + (sent[k] ? 20e3 : -20e3)) / fs;
            s += std::polar(0.1, ph);
        }
        x[(size_t)i] = std::complex<float>((float)s.real() + g(rng), (float)s.imag() + g(rng));
    }
    const Source src = writeFile("then", x, fs, fc);
    AnaReq q = request(AnaKind::Detect, src, n);
    // Gaps of up to 5 ms: the pulses join into one signal.
    q.detect.gapS = 5e-3;
    auto r = run(q);
    const Detection *pul = nullptr, *fsk = nullptr;
    for (const Detection& u : r->detect.sig) {
        if (near(u.fCenter, fc - 500e3, 5e3) && u.duration() > 0.04) pul = &u;
        if (near(u.fCenter, fc + 400e3, 10e3) && u.duration() > 0.09) fsk = &u;
    }
    check(pul && fsk, "the pulse train and the FSK burst are detected");
    if (!pul || !fsk) return;

    AnaReq p = request(AnaKind::Pulses, src, n);
    p.reg = detectRegion(r->req.reg, r->detect, *pul, AnaKind::Pulses, 0, n);
    check(p.reg.s0 < (int64_t)(0.1 * fs) && p.reg.s1 > (int64_t)(0.1485 * fs), "pulses: the region has a margin at both ends");
    auto rp = run(p);
    check(rp->pulse.pulses.size() == 20, fmt("pulses of the train: %.0f (20)", (double)rp->pulse.pulses.size()));
    check(near(rp->pulse.meanPri, 2.5e-3, 1e-5) && near(rp->pulse.meanWidth, 1e-3, 2e-5),
          fmt("PRI %.5f s (0.0025), width %.5f s (0.001)", rp->pulse.meanPri, rp->pulse.meanWidth));

    AnaReq y = request(AnaKind::Symbols, src, n);
    y.reg = detectRegion(r->req.reg, r->detect, *fsk, AnaKind::Symbols, 0, n);
    auto ry = run(y);
    check(near(ry->sym.rate, 10e3, 20), fmt("symbol rate of the FSK burst %.1f (10000)", ry->sym.rate));

    AnaReq d = request(AnaKind::Identify, src, n);
    d.reg = detectRegion(r->req.reg, r->detect, *fsk, AnaKind::Identify, 0, n);
    auto rd = run(d);
    check(!rd->ident.forms.empty() && rd->ident.forms[0].form == IdentForm::FSK2 && near(rd->ident.feat.rate, 10e3, 20),
          "identified: the FSK burst is " + (rd->ident.forms.empty() ? "unknown" : rd->ident.forms[0].text));
    d.reg = detectRegion(r->req.reg, r->detect, *pul, AnaKind::Identify, 0, n);
    auto rq = run(d);
    check(!rq->ident.forms.empty() && rq->ident.forms[0].form == IdentForm::Pulsed && near(rq->ident.feat.priS, 2.5e-3, 1e-5),
          "identified: the pulse train is " + (rq->ident.forms.empty() ? "unknown" : rq->ident.forms[0].text));

    AnaReq m = request(AnaKind::Demod, src, n);
    m.reg = detectRegion(r->req.reg, r->detect, *fsk, AnaKind::Demod, 0, n);
    m.digital.mode = (int)DemodMode::FSK;
    auto rm = run(m);
    // The bits that were sent, at the offset that fits best (the region can start in a symbol).
    size_t best = 0;
    for (int off = -12; off <= 12; ++off) {
        size_t ok = 0;
        for (size_t i = 0; i < sent.size(); ++i) {
            const ptrdiff_t k = (ptrdiff_t)i + off;
            if (k >= 0 && k < (ptrdiff_t)rm->digital.bits.size()) ok += rm->digital.bits[(size_t)k] == sent[i];
        }
        best = std::max(best, ok);
    }
    check(best >= sent.size() - 5, fmt("bits of the FSK burst: %.0f of %.0f are right", (double)best, (double)sent.size()));

    // The region stays in the segment, and the channel in the file's band.
    Detection wide = *fsk;
    wide.fLo = fc - 1e6;
    wide.fHi = fc + 1e6;
    const AnaRegion c = detectRegion(r->req.reg, r->detect, wide, AnaKind::Pulses, 610000, 700000);
    check(c.s0 == 610000 && c.s1 == 700000 && c.chanBw == fs, "clamped to the segment and the sample rate");
}

// The stages of detection on made-up spectrograms (issue #121): each one
// apart, with values that are known exactly.
void testDetectStages() {
    printf("detection stages\n");
    std::mt19937 rng(5);
    // A grid of noise: each cell the mean of F exponential values of mean m,
    // as in a spectrogram whose rows average F FFTs.
    auto noiseGrid = [&](int64_t rows, int nfft, int F, double m) {
        DetectGrid g;
        g.rows = rows;
        g.nfft = nfft;
        g.cell.resize((size_t)(rows * nfft));
        std::exponential_distribution<double> e(1 / m);
        for (double& c : g.cell) {
            double s = 0;
            for (int i = 0; i < F; ++i) s += e(rng);
            c = s / F;
        }
        return g;
    };
    auto nonEmpty = [](const std::vector<DetectGroup>& gs) {
        std::vector<const DetectGroup*> v;
        for (const DetectGroup& g : gs)
            if (g.cells >= 2) v.push_back(&g);
        return v;
    };
    const auto never = [] { return false; };

    // The noise floor: the mean of the noise, also with signals that are on
    // all the time in 20 % of the bins, or most of the time in all of them.
    {
        const double m = 1e-4;
        DetectGrid g = noiseGrid(500, 512, 4, m);
        const double f0 = detectNoiseFloor(g, 0, 512, 4);
        check(near(f0, m, 0.15 * m), fmt("noise floor %.3g (%.3g)", f0, m));
        for (int64_t r = 0; r < g.rows; ++r)
            for (int k = 100; k < 200; ++k) g.row(r)[k] += 1e-2;
        const double f1 = detectNoiseFloor(g, 0, 512, 4);
        check(near(f1, m, 0.15 * m), fmt("with tones in 20 %% of the bins: %.3g (%.3g)", f1, m));
        DetectGrid h = noiseGrid(500, 512, 4, m);
        for (int64_t r = 0; r < h.rows; r += 10)
            for (int k = 0; k < 512; ++k) h.row(r)[k] += 1e-2;  // a wideband burst in every 10th row
        const double f2 = detectNoiseFloor(h, 0, 512, 4);
        check(near(f2, m, 0.15 * m), fmt("with bursts in 10 %% of the rows: %.3g (%.3g)", f2, m));
        const double f3 = detectNoiseFloor(g, 300, 400, 4);  // only bins without the tones
        check(near(f3, m, 0.15 * m), fmt("in bins 300 to 400: %.3g (%.3g)", f3, m));
    }

    // Groups: a carrier, and a chirp that crosses it, stay two signals.
    {
        DetectGrid g = noiseGrid(400, 512, 4, 1e-6);
        for (int64_t r = 0; r < 400; ++r)
            for (int k = 250; k < 254; ++k) g.row(r)[k] = 1e-2;
        for (int64_t r = 100; r < 300; ++r) {
            const int c = 50 + (int)((r - 100) * 400 / 200);  // bin 50 to 450
            for (int k = c; k < c + 3; ++k) g.row(r)[k] = 1e-2;
        }
        DetectGroupParams p;
        p.ka = 0;
        p.kb = 512;
        p.thr = 1e-4;
        std::vector<DetectGroup> out;
        std::vector<int> owner;
        check(detectGroups(g, p, never, out, &owner) == DetectGroupStatus::Ok, "groups: ok");
        const auto v = nonEmpty(out);
        const DetectGroup* carrier = nullptr;
        const DetectGroup* chirp = nullptr;
        for (const DetectGroup* x : v) {
            int a = 0, b = 0;
            x->band(a, b);
            if (x->r0 == 0 && x->r1 == 399 && a == 250 && b == 253) carrier = x;
            if (x->r0 == 100 && x->r1 == 299 && a <= 52 && b >= 448) chirp = x;
        }
        check(v.size() == 2, fmt("a carrier and a chirp that crosses it: %.0f groups (2)", (double)v.size()));
        check(carrier != nullptr, "the carrier: rows 0 to 399, bins 250 to 253");
        check(chirp != nullptr, "the chirp: rows 100 to 299, bins 50 to 450, one group across the carrier");
        // Each cell over the threshold has the group that counted it, and no other cell has one.
        std::vector<int64_t> cells(out.size(), 0);
        bool right = owner.size() == g.cell.size();
        for (size_t i = 0; right && i < owner.size(); ++i) {
            if ((owner[i] >= 0) != (g.cell[i] > p.thr) || owner[i] >= (int)out.size()) right = false;
            else if (owner[i] >= 0) ++cells[(size_t)owner[i]];
        }
        for (size_t i = 0; right && i < out.size(); ++i) right = cells[i] == out[i].cells;
        check(right, "the owner of each cell is the group that has it");
        check(right && carrier && owner[150 * 512 + 251] == (int)(carrier - out.data()), "a cell of the carrier in the box of the chirp is of the carrier");
    }

    // A carrier with a gap: one signal across a gap of gapRows, two across a longer one.
    {
        auto gapped = [&](int64_t gap) {
            DetectGrid g = noiseGrid(200, 256, 4, 1e-6);
            for (int64_t r = 0; r < 200; ++r)
                if (r < 100 || r >= 100 + gap)
                    for (int k = 60; k < 64; ++k) g.row(r)[k] = 1e-2;
            DetectGroupParams p;
            p.ka = 0;
            p.kb = 256;
            p.thr = 1e-4;
            p.gapRows = 2;
            std::vector<DetectGroup> out;
            detectGroups(g, p, never, out);
            return nonEmpty(out).size();
        };
        check(gapped(2) == 1, fmt("a gap of 2 rows (gapRows 2): %.0f signal (1)", (double)gapped(2)));
        check(gapped(10) == 2, fmt("a gap of 10 rows: %.0f signals (2)", (double)gapped(10)));
    }

    // Too many cells over the threshold, and cancelling.
    {
        DetectGrid g = noiseGrid(300, 256, 4, 1e-4);
        DetectGroupParams p;
        p.ka = 0;
        p.kb = 256;
        p.thr = 1e-4;  // about a third of the noise cells
        p.maxRuns = 1000;
        std::vector<DetectGroup> out;
        check(detectGroups(g, p, never, out) == DetectGroupStatus::TooManyCells, "a threshold in the noise: too many cells");
        p.maxRuns = 16 << 20;
        check(detectGroups(g, p, [] { return true; }, out) == DetectGroupStatus::Cancelled, "cancelled");
    }

    // The measurements of one group of 10 rows x 10 bins, each cell 1e-2.
    {
        DetectGroup a;
        for (int64_t r = 10; r < 20; ++r)
            for (int k = 500; k < 510; ++k) a.add(r, k, 1e-2);
        DetectGroup b;  // one cell: noise
        b.add(50, 100, 1.0);
        DetectScale s;
        s.center = 1e6;
        s.binHz = 1000;
        s.enbw = 2;
        s.noiseLin = 1e-4;
        s.rowTime = [](int64_t r) { return 0.001 * (double)r; };
        DetectParams p;
        std::vector<Detection> out;
        bool trunc = true;
        detectMeasure({b, a}, 1024, s, p, out, trunc);
        check(out.size() == 1 && !trunc, fmt("one signal (the one-cell group is left out): %.0f", (double)out.size()));
        if (out.size() == 1) {
            const Detection& d = out[0];
            check(near(d.t0, 0.010, 1e-12) && near(d.t1, 0.020, 1e-12), fmt("time %.4f to %.4f s (0.010 to 0.020)", d.t0, d.t1));
            // Bin k spans center + (k - 512 - 0.5 ... k - 512 + 0.5) * binHz.
            check(near(d.fLo, 987500, 1e-6) && near(d.fHi, 997500, 1e-6), fmt("band %.0f to %.0f Hz (987500 to 997500)", d.fLo, d.fHi));
            check(near(d.fCenter, 992500, 1e-6), fmt("center %.1f Hz (992500)", d.fCenter));
            // 10 cells of 1e-2 in each row, over an ENBW of 2 bins: 0.05.
            check(near(d.powerDb, 10 * std::log10(0.05), 1e-9), fmt("power %.3f dBFS (%.3f)", d.powerDb, 10 * std::log10(0.05)));
            check(near(d.peakDb, -20, 1e-9) && near(d.snrDb, 20, 1e-9), fmt("peak %.1f dBFS (-20), SNR %.1f dB (20)", d.peakDb, d.snrDb));
            check(d.cells == 100, "100 cells");
        }
        p.minBwHz = 20e3;
        detectMeasure({a}, 1024, s, p, out, trunc);
        check(out.empty(), "a minimum bandwidth of 20 kHz leaves out the 10 kHz signal");
        p.minBwHz = 0;
        p.maxSignals = 1;
        DetectGroup c = a;
        c.r0 += 100;
        c.r1 += 100;
        detectMeasure({c, a}, 1024, s, p, out, trunc);
        check(out.size() == 1 && trunc && near(out[0].t0, 0.010, 1e-12), "maxSignals 1: the first signal in time, truncated");
    }

    // The signals as SigMF annotations: samples at the file rate, the band, label and comment.
    {
        Detection d1, d2;
        d1.t0 = 0.0100004;  // rounds to sample 10000 at 1 MS/s
        d1.t1 = 0.0200004;
        d1.fLo = 99e6;
        d1.fHi = 99.5e6;
        d1.fCenter = 99.25e6;
        d1.powerDb = -20;
        d1.snrDb = 30;
        d2.t0 = 0.5;
        d2.t1 = 0.5;  // shorter than a sample: one sample
        const auto an = detectAnnotations({d1, d2}, 1e6);
        check(an.size() == 2 && an[0].start == 10000 && an[0].count == 10000 && an[0].fLo == 99e6 && an[0].fHi == 99.5e6 &&
                  an[0].label == "signal 1" && an[0].comment == "center 99.250000 MHz, power -20.0 dBFS, SNR 30.0 dB",
              "annotations: sample 10000, 10000 samples, the band, the label and the comment");
        check(an.size() == 2 && an[1].start == 500000 && an[1].count == 1 && an[1].label == "signal 2",
              "a signal shorter than a sample is one sample long");
    }

    // The picture: max-pooled, and the largest frequency in row 0.
    {
        DetectGrid g;
        g.rows = 4096;
        g.nfft = 2048;
        g.cell.assign((size_t)(g.rows * g.nfft), 1e-6);
        g.row(4095)[2047] = 1.0;
        DetectRes d;
        detectImage(g, d);
        check(d.imgW == 2048 && d.imgH == 1024, fmt("%.0f x %.0f (2048 x 1024)", d.imgW, d.imgH));
        check(near(d.img[(size_t)d.imgW - 1], 0, 1e-6), "the last row's top bin is at the top right");
        check(near(d.img[0], -60, 1e-6), "the noise elsewhere: -60 dB");
    }
}

int main() {
    g_dir = os::makeTempDir("wvt_analysis_");
    if (g_dir.empty()) {
        perror("makeTempDir");
        return 1;
    }
    testMeasure();
    testSpectrum();
    testDensity();
    testHistogram();
    testConstellation();
    testPulses();
    testCorrelation();
    testSymbols();
    testCyclo();
    testDemod();
    testEvm();
    testBitRaster();
    testPhaseNoise();
    testRangeDoppler();
    testFftSameOnEachThread();
    testDetect();
    testDetectThen();
    testDetectStages();
    testCursors();
    testReport();
    if (!os::removeTree(g_dir)) printf("could not remove %s\n", g_dir.c_str());
    printf(failures ? "%d FAILED\n" : "all passed\n", failures);
    return failures ? 1 : 0;
}
