// suppress_check - suppression self-test (issue #161): the rules, the gain
// mask, the STFT suppressor (the attenuation in a box, the signals and the
// samples around it, the noise fill, reads in any blocks), the scan and its
// previews, signal shapes, the cancellation of tones and chirps, the spectral
// kurtosis, the AR interpolation of gaps, the settings as JSON, and the
// suppressed export.
//
//   suppress_check [scratch_dir]     exit status 0 = all checks passed

#include <chrono>
#include <cmath>
#include <cstdio>
#include <fstream>
#include <random>
#include <sstream>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include "common/json.h"
#include "common/os.h"
#include "dsp/dsp.h"
#include "dsp/extract.h"
#include "dsp/suppress.h"
#include "io/iq_file.h"

namespace {
int failures = 0;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}

std::string fmt(const char* f, double a, double b = 0) {
    char buf[200];
    snprintf(buf, sizeof buf, f, a, b);
    return buf;
}

double dB(double p) { return 10 * std::log10(std::max(p, 1e-30)); }

// Gaussian noise that is the same on every platform: std::normal_distribution's
// algorithm is up to the library (MSVC and libc++ give other numbers from the
// same seed), but mt19937_64's output is fixed by the standard. Box-Muller on it.
struct Gauss {
    double mean, sd;
    bool have = false;
    double spare = 0;
    Gauss(double m, double s) : mean(m), sd(s) {}
    double operator()(std::mt19937_64& rng) {
        if (have) {
            have = false;
            return mean + sd * spare;
        }
        auto uni = [&] { return ((double)(rng() >> 11) + 0.5) * (1.0 / 9007199254740992.0); };  // (0, 1)
        const double r = std::sqrt(-2 * std::log(uni())), a = 2 * M_PI * uni();
        spare = r * std::sin(a);
        have = true;
        return mean + sd * r * std::cos(a);
    }
};

// The test recording: 0.5 s at 1 MS/s around 100 MHz. Noise at about -60 dBFS,
// a tone at +100 kHz (always on) and a burst at -200 kHz from 0.2 to 0.3 s
// with 2 ms edges.
constexpr double kFs = 1e6, kFc = 100e6, kDur = 0.5;
constexpr double kToneF = 100e3, kToneA = 0.1;
constexpr double kBurstF = -200e3, kBurstA = 0.3, kBurst0 = 0.2, kBurst1 = 0.3;
constexpr double kNoise = 1e-3;  // per component

std::vector<cf> makeSignal() {
    const int64_t n = (int64_t)(kDur * kFs);
    std::vector<cf> x((size_t)n);
    std::mt19937_64 rng(161);
    Gauss g(0, kNoise);
    for (int64_t i = 0; i < n; ++i) {
        const double t = i / kFs;
        std::complex<double> v = kToneA * std::polar(1.0, 2 * M_PI * kToneF * t);
        // The burst rises and falls in 2 ms (raised cosine), as a transmitter does:
        // hard edges would spread over the whole band as clicks.
        const double rise = 2e-3, e = std::min(t - kBurst0, kBurst1 - t);
        if (e > 0) {
            const double env = e >= rise ? 1.0 : 0.5 - 0.5 * std::cos(M_PI * e / rise);
            v += kBurstA * env * std::polar(1.0, 2 * M_PI * kBurstF * t);
        }
        v += std::complex<double>(g(rng), g(rng));
        x[(size_t)i] = cf((float)v.real(), (float)v.imag());
    }
    return x;
}

bool writeFile(const std::string& path, const std::vector<cf>& x, SampleFormat f) {
    const int bps = formatBytesPerSample(f);
    std::vector<uint8_t> raw(x.size() * bps);
    encodeSamples(f, x.data(), (int64_t)x.size(), raw.data());
    FILE* o = fopen(path.c_str(), "wb");
    if (!o) return false;
    const bool ok = fwrite(raw.data(), 1, raw.size(), o) == raw.size();
    return fclose(o) == 0 && ok;
}

std::string readText(const std::string& path) {
    std::ifstream in(path, std::ios::binary);
    std::stringstream ss;
    ss << in.rdbuf();
    return ss.str();
}

// The power of the component at f (Hz from fc) in samples [a, b) of x: |mean of x e^-i2pi f t|^2.
double lineP(const std::vector<cf>& x, double f, int64_t a, int64_t b) {
    std::complex<double> acc = 0;
    for (int64_t i = a; i < b; ++i) acc += std::complex<double>(x[(size_t)i]) * std::polar(1.0, -2 * M_PI * f * i / kFs);
    return std::norm(acc / (double)(b - a));
}

// The power in [f0, f1] (Hz from fc) of samples [a, a + 4096 k): Hann-windowed FFTs.
double bandP(const std::vector<cf>& x, double f0, double f1, int64_t a, int64_t b) {
    const int N = 4096;
    auto fft = getFFT(N);
    std::vector<cf> X((size_t)N);
    double sum = 0;
    int cnt = 0;
    for (int64_t s = a; s + N <= b; s += N) {
        for (int i = 0; i < N; ++i) X[(size_t)i] = x[(size_t)(s + i)] * (float)(0.5 - 0.5 * std::cos(2 * M_PI * i / N));
        fft->forward(X.data());
        for (int k = 0; k < N; ++k) {
            const double f = (k < N / 2 ? k : k - N) * kFs / N;
            if (f >= f0 && f <= f1) sum += std::norm(X[(size_t)k]);
        }
        ++cnt;
    }
    return cnt ? sum / cnt : 0;
}

Source openSource(const std::string& path, SampleFormat f) {
    std::string err;
    Source s;
    s.file = IqFile::open(path, err);
    s.fp.fmt = f;
    s.fs = kFs;
    s.fc = kFc;
    return s;
}

std::vector<cf> readAll(const Suppressor& sup, int64_t n) {
    std::vector<cf> y((size_t)n);
    sup.read(0, n, y.data(), [] { return false; });
    return y;
}

const SuppressBox kBurstBox{kBurst0, kBurst1, kFc + kBurstF - 5e3, kFc + kBurstF + 5e3, nullptr};

void testRules() {
    printf("rules and mask\n");
    Detection d;
    d.t0 = 1;
    d.t1 = 1.5;
    d.fLo = 99e6;
    d.fHi = 99.2e6;
    d.fCenter = 99.1e6;
    d.powerDb = -30;
    d.snrDb = 25;
    SuppressRules r;
    check(suppressMatch(d, r), "no rule on: every signal matches");
    r.freq = {true, 99e6, 99.15e6};
    check(suppressMatch(d, r), "center frequency in range");
    r.bw = {true, 0, 100e3};
    check(!suppressMatch(d, r), "bandwidth out of range: no match (all rules must hold)");
    r.bw = {true, 200e3, 200e3};
    check(suppressMatch(d, r), "range ends are included");
    r.snr = {true, 30, 100};
    check(!suppressMatch(d, r), "SNR under the range");
    r.snr.on = false;
    r.time = {true, 0, 0.9};
    check(!suppressMatch(d, r), "start time after the range");
    r.time = {true, 0, 1};
    r.dur = {true, 0.4, 0.6};
    r.power = {true, -40, -20};
    check(suppressMatch(d, r), "duration and power in range");
    check(suppressBoxes({d, d}, r).size() == 2, "a box for each matching signal");

    // Rules from a signal, at +/- a percentage.
    SuppressRules fr;
    fr.snr = {true, 1, 2};
    SuppressFill fill;
    fill.pct = 5;
    suppressRulesFrom(d, fill, fr);
    check(fr.freq.on && std::fabs(fr.freq.lo - 99.1e6 * 0.95) < 1e-3 && std::fabs(fr.freq.hi - 99.1e6 * 1.05) < 1e-3,
          "fill: center frequency +/- 5 %");
    check(std::fabs(fr.bw.lo - 190e3) < 1e-6 && std::fabs(fr.bw.hi - 210e3) < 1e-6, "fill: bandwidth +/- 5 %");
    check(std::fabs(fr.dur.lo - 0.475) < 1e-12 && std::fabs(fr.dur.hi - 0.525) < 1e-12, "fill: duration +/- 5 %");
    check(!fr.power.on && fr.snr == SuppressRange{true, 1, 2} && !fr.time.on, "fill: the rules not chosen stay as they were");
    check(suppressMatch(d, fr) == false, "(the SNR rule that stayed still excludes it)");
    fill.snr = fill.power = true;
    fill.db = 2;
    fill.pct = 0;
    suppressRulesFrom(d, fill, fr);
    check(fr.power == SuppressRange{true, -32, -28} && fr.snr == SuppressRange{true, 23, 27}, "fill: power and SNR +/- dB");
    check(suppressMatch(d, fr), "fill at 0 %: the signal itself still matches (the ends are included)");

    SuppressParams p;
    p.attenuationDb = 40;
    p.rampS = 0.01;
    p.rampHz = 1e3;
    const SuppressMask m = suppressMask({{1, 2, 99e6, 99.1e6, nullptr}}, p, kFs);
    check(std::fabs(m.gain(1.5, 99.05e6) - 0.01) < 1e-9, "40 dB in the box: a gain of 0.01");
    check(m.gain(2.02, 99.05e6) == 1 && m.gain(1.5, 99.102e6) == 1, "1 past the ramp, in time and in frequency");
    check(std::fabs(m.gain(2.005, 99.05e6) - (1 - 0.99 * 0.5)) < 1e-9, "half the depth halfway down the time ramp");
    p.attenuationDb = kSuppressFullDb;
    p.marginS = 0.1;
    const SuppressMask m2 = suppressMask({{1, 2, 99e6, 99.1e6, nullptr}}, p, kFs);
    check(m2.gain(0.95, 99.05e6) == 0, "full: a gain of 0, and the margin widens the box");
}

void testJson() {
    printf("settings as JSON\n");
    DetectParams d;
    d.nfft = 2048;
    d.thresholdDb = 12;
    SuppressRules r;
    r.freq = {true, 99e6, 101e6};
    r.snr = {true, 10, 1e300};
    r.sk = {true, 0.5, 1.5};
    SuppressParams p;
    p.attenuationDb = kSuppressFullDb;
    p.noiseFill = true;
    p.marginHz = 2500;
    p.method = (int)SuppressMethod::Fixed;
    p.interpolate = true;
    const std::string j = suppressToJson(d, r, p);
    JsonValue v;
    std::string err;
    check(parseJson(j, v, err), "the JSON reads back: " + (err.empty() ? j : err));
    DetectParams d2;
    SuppressRules r2;
    SuppressParams p2;
    check(suppressFromJson(v, d2, r2, p2, err) && d2 == d && r2 == r && p2 == p, "the same settings come back" + err);
    auto bad = [&](const char* text, const char* what) {
        JsonValue b;
        std::string e;
        DetectParams dd;
        SuppressRules rr;
        SuppressParams pp;
        const bool ok = parseJson(text, b, e) && suppressFromJson(b, dd, rr, pp, e);
        check(!ok && !e.empty() && pp == SuppressParams(), std::string(what) + ": " + e);
    };
    bad(R"({"rules": {"color": {"lo": 1, "hi": 2}}})", "an unknown rule is refused");
    bad(R"({"rules": {"bw_hz": {"lo": 5, "hi": 1}}})", "hi below lo is refused");
    bad(R"({"attenuation_db": -3})", "a negative attenuation is refused");
    bad(R"({"nfft": 1000})", "an FFT size that is not a power of two is refused");
    bad(R"({"nfft": "big"})", "an FFT size that is not a number or auto is refused");
    bad(R"({"detect": {"window": "Triangle"}})", "an unknown window is refused");
    bad(R"([1, 2])", "not an object");
    bad(R"({"method": "magic"})", "an unknown method is refused");
}

void testSuppressor(const std::string& dir, const std::vector<cf>& x) {
    printf("suppressor\n");
    const std::string path = os::joinPath(dir, "burst.cf32");
    check(writeFile(path, x, SampleFormat::CF32), "test file written");
    const Source src = openSource(path, SampleFormat::CF32);
    const int64_t n = (int64_t)x.size();
    const int64_t c0 = (int64_t)((kBurst0 + 0.02) * kFs), c1 = (int64_t)((kBurst1 - 0.02) * kFs);

    SuppressParams p;
    p.nfft = 1024;  // the edges below are for this size
    p.method = (int)SuppressMethod::Fixed;
    p.attenuationDb = 40;
    const Suppressor sup(src, {kBurstBox}, p);
    const std::vector<cf> y = readAll(sup, n);
    const double drop = dB(lineP(y, kBurstF, c0, c1)) - dB(lineP(x, kBurstF, c0, c1));
    check(std::fabs(drop + 40) < 0.5, fmt("the burst drops by %.2f dB (40 wanted)", drop));
    const double tone = dB(lineP(y, kToneF, c0, c1)) - dB(lineP(x, kToneF, c0, c1));
    check(std::fabs(tone) < 0.01, fmt("the tone at the same time changes by %.4f dB", tone));
    const double nb = dB(bandP(y, 300e3, 400e3, c0, c1)) - dB(bandP(x, 300e3, 400e3, c0, c1));
    check(std::fabs(nb) < 0.1, fmt("the noise in another band changes by %.3f dB", nb));
    // Frames reach N samples (1024) and the ramp (one window) past the box: the rest is the file's own.
    const int64_t edge0 = (int64_t)(kBurst0 * kFs) - 2 * 1024 - 1, edge1 = (int64_t)(kBurst1 * kFs) + 2 * 1024 + 1;
    bool same = true;
    for (int64_t i = 0; i < n; ++i)
        if ((i < edge0 || i > edge1) && y[(size_t)i] != x[(size_t)i]) same = false;
    check(same, "the samples away from the box are unchanged, bit for bit");
    check(sup.touches(c0, 100) && !sup.touches(0, 1000) && !sup.touches(edge1 + 2000, 1000), "touches: near the box only");

    // Any blocks give the same samples (only the order of the additions can differ).
    std::vector<cf> z((size_t)n);
    int64_t pos = 0, step = 777;
    while (pos < n) {
        const int64_t m = std::min(step, n - pos);
        sup.read(pos, m, z.data() + pos, [] { return false; });
        pos += m;
        step = step * 3 % 100003 + 1;
    }
    double md = 0;
    for (int64_t i = 0; i < n; ++i) md = std::max(md, (double)std::abs(z[(size_t)i] - y[(size_t)i]));
    check(md < 1e-6, fmt("reads in odd blocks agree (largest difference %.2g)", md));

    // Removed: the burst is gone to the noise.
    p.attenuationDb = kSuppressFullDb;
    const std::vector<cf> yf = readAll(Suppressor(src, {kBurstBox}, p), n);
    const double left = dB(bandP(yf, kBurstF - 5e3, kBurstF + 5e3, c0, c1));
    const double noise = dB(bandP(x, kBurstF - 5e3, kBurstF + 5e3, (int64_t)(0.05 * kFs), (int64_t)(0.15 * kFs)));
    check(left < noise + 1, fmt("full: the band holds %.1f dB, the noise there before the burst %.1f dB", left, noise));
    // Noise fill: the band keeps the level of the noise, not a hole.
    p.noiseFill = true;
    const std::vector<cf> yn = readAll(Suppressor(src, {kBurstBox}, p), n);
    const double filled = dB(bandP(yn, kBurstF - 4e3, kBurstF + 4e3, c0, c1));
    const double ref = dB(bandP(x, kBurstF - 4e3, kBurstF + 4e3, (int64_t)(0.05 * kFs), (int64_t)(0.15 * kFs)));
    check(std::fabs(filled - ref) < 1.5, fmt("noise fill: %.1f dB in the band, the noise there %.1f dB", filled, ref));
    const std::vector<cf> yn2 = readAll(Suppressor(src, {kBurstBox}, p), n);
    check(yn == yn2, "the noise fill is the same on each read");
    // 0 dB changes nothing.
    p.attenuationDb = 0;
    p.noiseFill = false;
    check(readAll(Suppressor(src, {kBurstBox}, p), n) == x, "0 dB: the file's samples");

    printf("an STFT size for each box\n");
    const SuppressBox toneBox{0, kDur, kFc + kToneF - 1e3, kFc + kToneF + 1e3, nullptr};
    check(suppressAutoNfft(kBurstBox, kFs) == 4096 && suppressAutoNfft(toneBox, kFs) == 16384 &&
              suppressAutoNfft({0, 1e-4, 0, 1e6, nullptr}, kFs) == 64,
          fmt("auto sizes: the burst %.0f, the tone %.0f, a short wide pulse 64", suppressAutoNfft(kBurstBox, kFs),
              suppressAutoNfft(toneBox, kFs)));
    SuppressParams au;
    au.method = (int)SuppressMethod::Fixed;
    au.attenuationDb = 40;
    au.nfft = 0;
    const Suppressor two(src, {kBurstBox, toneBox}, au);
    check(two.nfft() == 16384, "two passes: the largest size is the tone's");
    const std::vector<cf> y2 = readAll(two, n);
    const double d2b = dB(lineP(y2, kBurstF, c0, c1)) - dB(lineP(x, kBurstF, c0, c1));
    const double d2t = dB(lineP(y2, kToneF, c0, c1)) - dB(lineP(x, kToneF, c0, c1));
    check(std::fabs(d2b + 40) < 0.5 && std::fabs(d2t + 40) < 0.5, fmt("both drop by 40 dB: the burst %.2f, the tone %.2f", d2b, d2t));
    const double n2 = dB(bandP(y2, 300e3, 400e3, c0, c1)) - dB(bandP(x, 300e3, 400e3, c0, c1));
    check(std::fabs(n2) < 0.1, fmt("the noise in another band changes by %.3f dB", n2));
    std::vector<cf> z2((size_t)n);
    for (int64_t at = 0, step = 5003; at < n; at += step) {
        const int64_t m = std::min(step, n - at);
        two.read(at, m, z2.data() + at, [] { return false; });
    }
    double md2 = 0;
    for (int64_t i = 0; i < n; ++i) md2 = std::max(md2, (double)std::abs(z2[(size_t)i] - y2[(size_t)i]));
    check(md2 < 1e-6, fmt("two passes: reads in blocks agree (%.2g)", md2));
    // The narrow tone: a long window cuts a narrower notch than 1024 points.
    SuppressParams fixedN = au;
    fixedN.nfft = 1024;
    const std::vector<cf> y1 = readAll(Suppressor(src, {toneBox}, fixedN), n);
    const std::vector<cf> yA = readAll(Suppressor(src, {toneBox}, au), n);
    const double side1 = dB(bandP(y1, kToneF + 3e3, kToneF + 6e3, c0, c1)) - dB(bandP(x, kToneF + 3e3, kToneF + 6e3, c0, c1));
    const double sideA = dB(bandP(yA, kToneF + 3e3, kToneF + 6e3, c0, c1)) - dB(bandP(x, kToneF + 3e3, kToneF + 6e3, c0, c1));
    // Both are changes at the level of the noise's own variation in 3 kHz: which one is
    // smaller depends on the noise, so the check is that each stays small.
    check(std::fabs(sideA) < 0.5 && std::fabs(side1) < 1,
          fmt("next to the tone (3 to 6 kHz): auto changes it by %.2f dB, 1024 points by %.2f dB", sideA, side1));

    printf("adaptive (Wiener) suppressor\n");
    SuppressParams a;
    a.method = (int)SuppressMethod::Adaptive;
    a.attenuationDb = 60;
    const std::vector<cf> ya = readAll(Suppressor(src, {kBurstBox}, a), n);
    const double adrop = dB(lineP(ya, kBurstF, c0, c1)) - dB(lineP(x, kBurstF, c0, c1));
    check(adrop < -55, fmt("the burst drops by %.1f dB (at most 60)", adrop));
    // Removed (no floor): the burst's band is left at the noise, not a hole.
    SuppressParams af = a;
    af.attenuationDb = kSuppressFullDb;
    const std::vector<cf> yaf = readAll(Suppressor(src, {kBurstBox}, af), n);
    const double aband = dB(bandP(yaf, kBurstF - 4e3, kBurstF + 4e3, c0, c1));
    check(std::fabs(aband - ref) < 1.5, fmt("removed: the band is left at the noise, %.1f dB (the noise there %.1f dB)", aband, ref));
    const double atone = dB(lineP(ya, kToneF, c0, c1)) - dB(lineP(x, kToneF, c0, c1));
    check(std::fabs(atone) < 0.01, fmt("the tone changes by %.4f dB", atone));
    // A box with noise only in it: (almost) nothing changes.
    const SuppressBox quiet{kBurst0, kBurst1, kFc + 300e3, kFc + 400e3, nullptr};
    const std::vector<cf> yq = readAll(Suppressor(src, {quiet}, a), n);
    const double qp = dB(bandP(yq, 310e3, 390e3, c0, c1)) - dB(bandP(x, 310e3, 390e3, c0, c1));
    std::vector<cf> diff((size_t)n);
    for (int64_t i = 0; i < n; ++i) diff[(size_t)i] = yq[(size_t)i] - x[(size_t)i];
    const double qd = dB(bandP(diff, 310e3, 390e3, c0, c1)) - dB(bandP(x, 310e3, 390e3, c0, c1));
    check(std::fabs(qp) < 0.3 && qd < -15,
          fmt("a box of noise: its power changes by %.2f dB, the change is %.1f dB under it", qp, qd));
    // Fixed at the same depth over that noise leaves a hole.
    SuppressParams fx = a;
    fx.method = (int)SuppressMethod::Fixed;
    const double hole = dB(bandP(readAll(Suppressor(src, {quiet}, fx), n), 310e3, 390e3, c0, c1)) -
                        dB(bandP(x, 310e3, 390e3, c0, c1));
    check(hole < -50, fmt("(fixed: the same box is a hole, %.1f dB)", hole));
}

void testScan(const std::string& dir) {
    printf("scan and previews\n");
    const Source src = openSource(os::joinPath(dir, "burst.cf32"), SampleFormat::CF32);
    SuppressScanReq q;
    q.src = src;
    q.s0 = 0;
    q.s1 = (int64_t)(kDur * kFs);
    auto never = [] { return false; };
    auto r = suppressScan(q, never);
    check(r && r->err.empty(), "the scan runs" + (r ? r->err : std::string()));
    if (!r) return;
    const DetectRes& d = r->detect;
    check(d.sig.size() == 2, fmt("2 signals found (%.0f)", (double)d.sig.size()));
    if (getenv("SUPPRESS_DEBUG"))
        for (const Detection& u : d.sig)
            printf("    %.4f-%.4f s  %.1f..%.1f kHz  %.1f dBFS  snr %.1f\n", u.t0, u.t1, (u.fLo - kFc) / 1e3,
                   (u.fHi - kFc) / 1e3, u.powerDb, u.snrDb);
    SuppressRules rules;
    rules.dur = {true, 0, 0.2};
    const auto boxes = suppressBoxes(d.sig, rules);
    check(boxes.size() == 1 && std::fabs(0.5 * (boxes[0].fLo + boxes[0].fHi) - (kFc + kBurstF)) < 5e3 &&
              std::fabs(boxes[0].t0 - kBurst0) < 0.01 && std::fabs(boxes[0].t1 - kBurst1) < 0.01,
          "a duration rule selects the burst alone, at its time and frequency");

    // The band limits the search.
    SuppressScanReq qb = q;
    qb.bandLo = kFc;
    qb.bandHi = kFc + 300e3;
    auto rb = suppressScan(qb, never);
    check(rb && rb->detect.sig.size() == 1 && rb->detect.sig[0].fCenter > kFc, "a band: only the tone in it");

    SuppressParams p;
    p.method = (int)SuppressMethod::Fixed;
    p.attenuationDb = 30;
    const SuppressMask m = suppressMask(boxes, p, kFs);
    std::vector<float> after;
    suppressPreview(d, m, p, after);
    check(after.size() == d.img.size(), "the preview has the picture's size");
    // The pixel at the middle of the burst.
    auto px = [&](double t, double f) {
        const int x = (int)((t - d.tLo) / (d.tHi - d.tLo) * d.imgW);
        const int y = (int)((d.fHi - f) / (d.fHi - d.fLo) * d.imgH);
        return (size_t)y * d.imgW + x;
    };
    const size_t pb = px(0.25, kFc + kBurstF), pt = px(0.25, kFc + kToneF);
    check(std::fabs(after[pb] - (d.img[pb] - 30)) < 0.01, fmt("preview: the burst 30 dB down (%.1f dB)", after[pb] - d.img[pb]));
    check(after[pt] == d.img[pt], "preview: the tone unchanged");

    SuppressRenderReq rq;
    rq.scan = std::move(q);
    rq.geom = r->geom;
    rq.boxes = boxes;
    rq.params = p;
    auto rr = suppressRender(rq, never);
    check(rr && rr->err.empty() && rr->imgW == d.imgW && rr->imgH == d.imgH, "the render has the picture's size");
    if (rr && rr->img.size() == d.img.size()) {
        const double rd = rr->img[pb] - d.img[pb];
        check(std::fabs(rd + 30) < 2, fmt("render: the burst %.1f dB down (30 wanted)", rd));
        check(std::fabs(rr->img[pt] - d.img[pt]) < 0.05, fmt("render: the tone changes %.3f dB", rr->img[pt] - d.img[pt]));
        check(rr->inCells > 0 && std::fabs(rr->inChangeDb + 30) < 1,
              fmt("render numbers: %.2f dB in the boxes (30 wanted), %.0f cells", rr->inChangeDb, (double)rr->inCells));
        check(rr->outCells > 0 && std::fabs(rr->outChangeDb) < 0.01 && rr->outMaxDb < 0.5,
              fmt("render numbers: outside %.4f dB, the largest cell %.3f dB", rr->outChangeDb, rr->outMaxDb));
        SuppressRenderReq ra = rq;
        ra.params.method = (int)SuppressMethod::Adaptive;
        ra.params.attenuationDb = kSuppressFullDb;
        auto rra = suppressRender(ra, never);
        check(rra && std::fabs(rra->inOverNoiseDb) < 2,
              fmt("render numbers, adaptive removal: the boxes are left %.2f dB over the noise", rra ? rra->inOverNoiseDb : 99));
    }
}

// A linear chirp from -400 kHz to -300 kHz between 0.1 and 0.4 s (2 ms edges), in
// the noise of makeSignal; with chirp = false, the same noise alone.
constexpr double kCh0 = 0.1, kCh1 = 0.4, kChF0 = -400e3, kChF1 = -300e3, kChA = 0.1;
std::complex<double> chirpAt(double t) {
    const double k = (kChF1 - kChF0) / (kCh1 - kCh0), u = t - kCh0;
    return std::polar(1.0, 2 * M_PI * (kChF0 * u + 0.5 * k * u * u));
}
std::vector<cf> makeChirp(bool chirp) {
    const int64_t n = (int64_t)(kDur * kFs);
    std::vector<cf> x((size_t)n);
    std::mt19937_64 rng(1610);
    Gauss g(0, kNoise);
    for (int64_t i = 0; i < n; ++i) {
        const double t = i / kFs, e = std::min(t - kCh0, kCh1 - t), rise = 2e-3;
        std::complex<double> v(g(rng), g(rng));
        if (chirp && e > 0) v += kChA * (e >= rise ? 1.0 : 0.5 - 0.5 * std::cos(M_PI * e / rise)) * chirpAt(t);
        x[(size_t)i] = cf((float)v.real(), (float)v.imag());
    }
    return x;
}

// Cancel: a carrier that drifts (+/- 3 kHz, 2 Hz around +150 kHz) and a chirp
// (-300 to -250 kHz), 0.1 to 0.4 s, with the noise alone kept to compare.
constexpr double kCa0 = 0.1, kCa1 = 0.4, kCarF = 150e3, kCarDev = 3e3, kCarRate = 2, kCaA = 0.05;
constexpr double kCcF0 = -300e3, kCcF1 = -250e3;
std::complex<double> carrierAt(double t) {
    return std::polar(1.0, 2 * M_PI * kCarF * t - kCarDev / kCarRate * std::cos(2 * M_PI * kCarRate * t));
}
std::complex<double> chirp2At(double t) {
    const double k = (kCcF1 - kCcF0) / (kCa1 - kCa0), u = t - kCa0;
    return std::polar(1.0, 2 * M_PI * (kCcF0 * u + 0.5 * k * u * u));
}
std::vector<cf> makeCancel(bool sig) {
    const int64_t n = (int64_t)(kDur * kFs);
    std::vector<cf> x((size_t)n);
    std::mt19937_64 rng(16100);
    Gauss g(0, kNoise);
    for (int64_t i = 0; i < n; ++i) {
        const double t = i / kFs, e = std::min(t - kCa0, kCa1 - t), rise = 2e-3;
        std::complex<double> v(g(rng), g(rng));
        if (sig && e > 0) {
            const double env = e >= rise ? 1.0 : 0.5 - 0.5 * std::cos(M_PI * e / rise);
            v += kCaA * env * (carrierAt(t) + chirp2At(t));
        }
        x[(size_t)i] = cf((float)v.real(), (float)v.imag());
    }
    return x;
}

void testCancel(const std::string& dir) {
    printf("cancel: tones and chirps\n");
    const std::vector<cf> x = makeCancel(true), noise = makeCancel(false);
    const std::string path = os::joinPath(dir, "cancel.cf32");
    writeFile(path, x, SampleFormat::CF32);
    const Source src = openSource(path, SampleFormat::CF32);
    const int64_t n = (int64_t)x.size();
    const std::vector<SuppressBox> boxes = {
        {kCa0, kCa1, kFc + kCarF - kCarDev - 2e3, kFc + kCarF + kCarDev + 2e3, nullptr},
        {kCa0, kCa1, kFc + kCcF0 - 2e3, kFc + kCcF1 + 2e3, nullptr}};
    const int64_t a = (int64_t)(0.15 * kFs), b = (int64_t)(0.35 * kFs);
    // What differs from the noise alone in a band, over the noise there.
    auto errDb = [&](const std::vector<cf>& y, double f0, double f1) {
        std::vector<cf> e((size_t)n);
        for (int64_t i = 0; i < n; ++i) e[(size_t)i] = y[(size_t)i] - noise[(size_t)i];
        return dB(bandP(e, f0, f1, a, b)) - dB(bandP(noise, f0, f1, a, b));
    };
    SuppressParams p;
    p.attenuationDb = kSuppressFullDb;
    p.method = (int)SuppressMethod::Adaptive;
    const std::vector<cf> ya = readAll(Suppressor(src, boxes, p), n);
    p.method = (int)SuppressMethod::Cancel;
    const Suppressor sup(src, boxes, p);
    const std::vector<cf> yc = readAll(sup, n);
    check(!sup.tones().empty(), fmt("the fit finds the tones in %.0f blocks", (double)sup.tones().size()));
    const double sig = dB(bandP(x, kCarF - 5e3, kCarF + 5e3, a, b)) - dB(bandP(noise, kCarF - 5e3, kCarF + 5e3, a, b));
    const double carA = errDb(ya, kCarF - 5e3, kCarF + 5e3), carC = errDb(yc, kCarF - 5e3, kCarF + 5e3);
    check(carC < -10 && carC < carA - 5,
          fmt("the drifting carrier (%.0f dB over the noise): what is left differs from the noise by %.1f dB of it", sig, carC) +
              fmt(" (adaptive: %.1f dB)", carA));
    const double chA = errDb(ya, kCcF0 + 3e3, kCcF1 - 3e3), chC = errDb(yc, kCcF0 + 3e3, kCcF1 - 3e3);
    check(chC < -10 && chC < chA - 5, fmt("the chirp: %.1f dB of the noise (adaptive: %.1f dB)", chC, chA));
    bool same = true;
    for (int64_t i = 0; i < (int64_t)(0.05 * kFs); ++i) same = same && yc[(size_t)i] == x[(size_t)i];
    check(same, "the samples before the boxes are the file's, bit for bit");
    // Another band does not change.
    const double other = dB(bandP(yc, 300e3, 400e3, a, b)) - dB(bandP(x, 300e3, 400e3, a, b));
    check(std::fabs(other) < 0.01, fmt("another band changes by %.4f dB", other));
    // A box of noise: no tone, nothing to cancel.
    const Suppressor q(src, {{kCa0, kCa1, kFc + 350e3, kFc + 360e3, nullptr}}, p);
    check(q.tones().empty(), fmt("a box of noise has no tone (%.0f blocks)", (double)q.tones().size()));
    // The method in the settings.
    JsonValue v;
    std::string err;
    DetectParams d;
    SuppressRules r;
    SuppressParams p2;
    check(parseJson(suppressToJson(d, r, p), v, err) && suppressFromJson(v, d, r, p2, err) &&
              p2.method == (int)SuppressMethod::Cancel,
          "\"method\": \"cancel\" in the settings" + err);
}

// The spectral kurtosis: a tone at +100 kHz, Gaussian noise 20 kHz wide at
// -100 kHz, and pulses of a tone at +300 kHz (1 ms every 8 ms), all from 0.1 to
// 0.4 s.
void testKurtosis(const std::string& dir) {
    printf("spectral kurtosis\n");
    const int64_t n = (int64_t)(kDur * kFs);
    std::vector<cf> x((size_t)n);
    std::mt19937_64 rng(16101);
    Gauss g(0, kNoise);
    Gauss gs(0, 1);
    // The noise: complex Gaussian bins in -110 to -90 kHz, to the time domain.
    const int N = 1 << 19;
    std::vector<cf> band((size_t)N, cf(0, 0));
    for (int k = 0; k < N; ++k) {
        const double f = (k < N / 2 ? k : k - N) * kFs / N;
        if (f > -110e3 && f < -90e3) band[(size_t)k] = cf((float)gs(rng), (float)gs(rng));
    }
    double bp = 0;
    for (cf& v : band) v = std::conj(v);
    getFFT(N)->forward(band.data());
    for (cf& v : band) v = std::conj(v);  // conj(fft(conj(X))): the inverse, up to the scale
    for (const cf& v : band) bp += std::norm(v);
    const float bs = (float)(0.02 / std::sqrt(bp / N));  // 0.02 rms
    // The gate: pulses of 1024 samples every 8192, with 64-sample raised-cosine edges.
    std::vector<double> gate((size_t)n, 0.0);
    {
        std::vector<double> raw((size_t)n);
        for (int64_t i = 0; i < n; ++i) raw[(size_t)i] = (i & 8191) < 1024;
        for (int64_t i = 0; i < n; ++i) {
            double a = 0, w = 0;
            for (int j = -32; j <= 32; ++j) {
                const double h = 0.5 + 0.5 * std::cos(M_PI * j / 33.0);
                const int64_t m = std::clamp<int64_t>(i + j, 0, n - 1);
                a += h * raw[(size_t)m];
                w += h;
            }
            gate[(size_t)i] = a / w;
        }
    }
    for (int64_t i = 0; i < n; ++i) {
        const double t = i / kFs;
        std::complex<double> v(g(rng), g(rng));
        if (t >= 0.1 && t < 0.4) {
            const double e = std::min(t - 0.1, 0.4 - t), env = e >= 2e-3 ? 1.0 : 0.5 - 0.5 * std::cos(M_PI * e / 2e-3);
            v += env * 0.02 * std::polar(1.0, 2 * M_PI * 100e3 * t);
            v += env * std::complex<double>(band[(size_t)i] * bs);
            v += env * gate[(size_t)i] * 0.02 * std::polar(1.0, 2 * M_PI * 300e3 * t);
        }
        x[(size_t)i] = cf((float)v.real(), (float)v.imag());
    }
    const std::string path = os::joinPath(dir, "kurtosis.cf32");
    writeFile(path, x, SampleFormat::CF32);
    SuppressScanReq q;
    q.src = openSource(path, SampleFormat::CF32);
    q.s0 = 0;
    q.s1 = n;
    q.detect.gapS = 0.02;  // the pulses are one signal
    auto r = suppressScan(q, [] { return false; });
    if (!r || !r->err.empty()) {
        check(false, "the scan runs");
        return;
    }
    double tone = NAN, noise = NAN, pulsed = NAN;
    for (size_t i = 0; i < r->detect.sig.size(); ++i) {
        const double f = r->detect.sig[i].fCenter - kFc, sk = r->shapes[i]->sk;
        if (std::fabs(f - 100e3) < 5e3) tone = sk;
        else if (std::fabs(f + 100e3) < 10e3) noise = sk;
        else if (std::fabs(f - 300e3) < 5e3) pulsed = sk;
    }
    check(tone < 0.3, fmt("a tone: about 0 (%.2f)", tone));
    check(noise > 0.7 && noise < 1.3, fmt("noise 20 kHz wide: about 1 (%.2f)", noise));
    check(pulsed > 1.5, fmt("pulses of a tone: over 1 (%.2f)", pulsed));
    SuppressRules rules;
    rules.sk = {true, 0.7, 1.3};
    const auto boxes = suppressBoxes(r->detect.sig, rules, r->shapes);
    check(boxes.size() == 1 && std::fabs(0.5 * (boxes[0].fLo + boxes[0].fHi) - kFc + 100e3) < 10e3,
          fmt("a rule of 0.7 to 1.3 selects the noise alone (%.0f boxes)", (double)boxes.size()));
    check(!suppressMatch(r->detect.sig[0], rules), "a signal with no kurtosis does not match a rule on it");
    SuppressFill fill;
    fill.freq = fill.bw = fill.dur = false;
    fill.sk = true;
    SuppressRules fr;
    suppressRulesFrom(r->detect.sig[0], fill, fr, 0.5);
    check(fr.sk == SuppressRange{true, 0.2, 0.8} && !fr.freq.on, "fill: the kurtosis +/- 0.3");
}

// Interpolate: a tone at +100 kHz and a burst of white noise over the whole band,
// 2 ms at 0.25 s (an impulse), with the same recording without the burst.
std::vector<cf> makeGap(bool burst) {
    const int64_t n = (int64_t)(kDur * kFs);
    std::vector<cf> x((size_t)n);
    std::mt19937_64 rng(16102), rb(7);
    Gauss g(0, kNoise), gb(0, 0.3);
    for (int64_t i = 0; i < n; ++i) {
        const double t = i / kFs;
        std::complex<double> v = kToneA * std::polar(1.0, 2 * M_PI * kToneF * t) + std::complex<double>(g(rng), g(rng));
        if (burst && i >= 250000 && i < 252000) v += std::complex<double>(gb(rb), gb(rb));
        x[(size_t)i] = cf((float)v.real(), (float)v.imag());
    }
    return x;
}

void testGap(const std::string& dir) {
    printf("interpolate: AR models across a gap\n");
    const std::vector<cf> x = makeGap(true), clean = makeGap(false);
    const std::string path = os::joinPath(dir, "gap.cf32");
    writeFile(path, x, SampleFormat::CF32);
    const Source src = openSource(path, SampleFormat::CF32);
    const int64_t n = (int64_t)x.size(), g0 = 250000, g1 = 252000;
    const SuppressBox box{0.25, 0.252, kFc - 0.5 * kFs, kFc + 0.5 * kFs, nullptr};
    SuppressParams p;
    p.attenuationDb = kSuppressFullDb;
    p.interpolate = true;
    int64_t a = 0, b = 0;
    check(suppressGapBox(box, p, kFs, a, b) && a == g0 && b == g1, fmt("the burst's box is a gap of %.0f samples", (double)(b - a)));
    const SuppressBox narrow{0.25, 0.252, kFc - 50e3, kFc + 50e3, nullptr};
    check(!suppressGapBox(narrow, p, kFs, a, b), "a box narrower than half the band is not");
    const Suppressor sup(src, {box}, p);
    const std::vector<cf> y = readAll(sup, n);
    // The tone across the gap: what differs from the recording without the burst.
    auto toneErr = [&](const std::vector<cf>& v) {
        std::complex<double> e = 0, c = 0;
        for (int64_t i = g0; i < g1; ++i) {
            const std::complex<double> r = std::polar(1.0, -2 * M_PI * kToneF * i / kFs);
            e += (std::complex<double>(v[(size_t)i]) - std::complex<double>(clean[(size_t)i])) * r;
            c += std::complex<double>(clean[(size_t)i]) * r;
        }
        return dB(std::norm(e)) - dB(std::norm(c));
    };
    auto powerDb = [&](const std::vector<cf>& v) {
        double s = 0, c = 0;
        for (int64_t i = g0; i < g1; ++i) {
            s += std::norm(v[(size_t)i]);
            c += std::norm(clean[(size_t)i]);
        }
        return dB(s) - dB(c);
    };
    p.interpolate = false;
    const std::vector<cf> ya = readAll(Suppressor(src, {box}, p), n);
    const double te = toneErr(y), ta = toneErr(ya);
    check(te < -30 && te < ta - 10, fmt("the tone goes on through the gap: it differs by %.1f dB (adaptive: %.1f dB)", te, ta));
    const double pw = powerDb(y), pa = powerDb(ya);
    check(std::fabs(pw) < 0.5, fmt("the power in the gap is that without the burst (%+.2f dB; adaptive %+.2f dB)", pw, pa));
    bool same = true;
    for (int64_t i = 0; i < n; ++i)
        if (i < g0 || i >= g1) same = same && y[(size_t)i] == x[(size_t)i];
    check(same, "the samples outside the gap are the file's, bit for bit");
    std::vector<cf> part((size_t)3000);
    sup.read(g0 - 1000, 3000, part.data(), [] { return false; });
    double d = 0;
    for (int i = 0; i < 3000; ++i) d = std::max(d, (double)std::abs(part[(size_t)i] - y[(size_t)(g0 - 1000 + i)]));
    check(d == 0, fmt("a read that starts before the gap gives the same samples (%.2g)", d));
    check(sup.touches(g0 + 10, 10) && !sup.touches(0, 1000) && sup.boxesIn(0, n) == 1, "touches and boxesIn see the gap");
}

void testShape(const std::string& dir) {
    printf("signal-shaped masks\n");
    const std::vector<cf> x = makeChirp(true), noise = makeChirp(false);
    const std::string path = os::joinPath(dir, "chirp.cf32");
    writeFile(path, x, SampleFormat::CF32);
    const Source src = openSource(path, SampleFormat::CF32);
    const int64_t n = (int64_t)x.size();
    SuppressScanReq q;
    q.src = src;
    q.s0 = 0;
    q.s1 = n;
    auto r = suppressScan(q, [] { return false; });
    check(r && r->err.empty() && r->detect.sig.size() == 1 && r->shapes.size() == 1,
          fmt("the scan finds the chirp alone (%.0f signals), with its shape", r ? (double)r->detect.sig.size() : -1));
    if (!r || r->detect.sig.size() != 1) return;
    const SuppressShape& sh = *r->shapes[0];
    size_t on = 0;
    for (uint8_t v : sh.on) on += v;
    check(on > 0 && on < sh.on.size() / 4, fmt("its cells are a small part of its box (%.1f %%)", 100.0 * on / sh.on.size()));
    const auto boxes = suppressBoxes(r->detect.sig, SuppressRules(), r->shapes);
    const int64_t a = (int64_t)(0.15 * kFs), b = (int64_t)(0.35 * kFs);
    auto chirpP = [&](const std::vector<cf>& y) {  // the chirp's power in y: dechirped, then the mean
        std::complex<double> acc = 0;
        for (int64_t i = a; i < b; ++i) acc += std::complex<double>(y[(size_t)i]) * std::conj(chirpAt(i / kFs));
        return std::norm(acc / (double)(b - a));
    };
    auto errDb = [&](const std::vector<cf>& y) {  // what differs from the noise alone, in the chirp's band
        std::vector<cf> e((size_t)n);
        for (int64_t i = 0; i < n; ++i) e[(size_t)i] = y[(size_t)i] - noise[(size_t)i];
        return dB(bandP(e, kChF0 + 5e3, kChF1 - 5e3, a, b)) - dB(bandP(noise, kChF0 + 5e3, kChF1 - 5e3, a, b));
    };
    SuppressParams p;
    p.method = (int)SuppressMethod::Fixed;
    p.attenuationDb = 40;
    p.shaped = false;
    const std::vector<cf> yb = readAll(Suppressor(src, boxes, p), n);
    p.shaped = true;
    const std::vector<cf> ys = readAll(Suppressor(src, boxes, p), n);
    const double dropB = dB(chirpP(yb)) - dB(chirpP(x)), dropS = dB(chirpP(ys)) - dB(chirpP(x));
    check(dropS < -30, fmt("shape: the chirp drops by %.1f dB (the box: %.1f dB)", dropS, dropB));
    // Removed: the box takes the noise in its whole band, the shape only along the chirp.
    p.attenuationDb = kSuppressFullDb;
    p.shaped = false;
    const double eb = errDb(readAll(Suppressor(src, boxes, p), n));
    p.shaped = true;
    const double es = errDb(readAll(Suppressor(src, boxes, p), n));
    check(eb > -1, fmt("removed with the box: the noise in its band goes too (the change is %.1f dB of it)", eb));
    check(es < -6, fmt("removed with the shape: most of the noise stays (the change is %.1f dB of it)", es));
    p.attenuationDb = 40;
    // The mask follows the chirp: full on it, none far from it.
    const SuppressMask m = suppressMask(boxes, p, kFs);
    const double t = 0.25, fOn = kFc + kChF0 + (kChF1 - kChF0) * (t - kCh0) / (kCh1 - kCh0);
    check(m.gain(t, fOn) < 0.011 && m.gain(t, fOn + 40e3) == 1 && m.gain(t, fOn - 40e3) == 1,
          fmt("the mask: %.3f on the chirp, 1 at 40 kHz from it", m.gain(t, fOn)));
}

// A chirp (-200 to +200 kHz, 0.1 to 0.4 s) that crosses a carrier at +50 kHz and
// noise 20 kHz wide at -100 kHz, both on all the time (issue #167): the
// suppression of the chirp leaves the two others as they are, away from the
// places where the chirp crosses them.
void testCrossing(const std::string& dir) {
    printf("a chirp that crosses other signals\n");
    constexpr double f0 = -200e3, f1 = 200e3, fTone = 50e3, fBand = -100e3;
    const double rate = (f1 - f0) / (kCh1 - kCh0);
    const int64_t n = (int64_t)(kDur * kFs);
    auto chirp = [&](double t) {
        const double u = t - kCh0;
        return std::polar(1.0, 2 * M_PI * (f0 * u + 0.5 * rate * u * u));
    };
    // The noise band: 20 kHz of white noise, made of 400 tones 50 Hz apart with random phases.
    std::mt19937_64 rng(167);
    Gauss g(0, kNoise);
    std::vector<std::complex<double>> tone, step;
    for (int i = 0; i < 400; ++i) {
        tone.push_back(std::polar(0.05 / std::sqrt(400.0), 2 * M_PI * (double)(rng() >> 11) / 9007199254740992.0));
        step.push_back(std::polar(1.0, 2 * M_PI * (fBand - 10e3 + 50.0 * i + 13.0) / kFs));
    }
    std::vector<cf> x((size_t)n), alone((size_t)n);  // alone: the chirp and the noise only
    for (int64_t i = 0; i < n; ++i) {
        const double t = i / kFs, e = std::min(t - kCh0, kCh1 - t);
        std::complex<double> v(g(rng), g(rng));
        if (e > 0) v += 0.05 * (e >= 2e-3 ? 1.0 : 0.5 - 0.5 * std::cos(M_PI * e / 2e-3)) * chirp(t);
        alone[(size_t)i] = cf((float)v.real(), (float)v.imag());
        v += 0.1 * std::polar(1.0, 2 * M_PI * fTone * t);
        for (size_t k = 0; k < tone.size(); ++k) {
            v += tone[k];
            tone[k] *= step[k];
        }
        x[(size_t)i] = cf((float)v.real(), (float)v.imag());
    }
    const std::string path = os::joinPath(dir, "crossing.cf32");
    writeFile(path, x, SampleFormat::CF32);
    SuppressScanReq q;
    q.src = openSource(path, SampleFormat::CF32);
    q.s0 = 0;
    q.s1 = n;
    auto r = suppressScan(q, [] { return false; });
    if (!r || !r->err.empty()) {
        check(false, "the scan runs");
        return;
    }
    SuppressRules rules;
    rules.bw = {true, 300e3, 500e3};
    const auto boxes = suppressBoxes(r->detect.sig, rules, r->shapes);
    check(boxes.size() == 1, fmt("the bandwidth selects the chirp alone (%.0f of %.0f signals)", (double)boxes.size(), (double)r->detect.sig.size()));
    if (boxes.size() != 1) return;
    // Its kurtosis is that of the chirp without the others.
    const std::string pathA = os::joinPath(dir, "crossing_alone.cf32");
    writeFile(pathA, alone, SampleFormat::CF32);
    SuppressScanReq qa = q;
    qa.src = openSource(pathA, SampleFormat::CF32);
    auto ra = suppressScan(qa, [] { return false; });
    const double skA = ra && ra->shapes.size() == 1 ? ra->shapes[0]->sk : NAN, sk = boxes[0].shape ? boxes[0].shape->sk : NAN;
    check(std::fabs(sk - skA) < 0.1, fmt("its kurtosis is its own: %.2f (%.2f for the chirp alone)", sk, skA));
    // It crosses the noise at 0.175 s and the carrier at 0.2875 s.
    struct Part {
        const char* what;
        double f, half, t0, t1;
    };
    const Part parts[] = {{"the carrier before the crossing", fTone, 3e3, 0.12, 0.26}, {"the carrier after it", fTone, 3e3, 0.32, 0.38},
                          {"the noise band before the crossing", fBand, 12e3, 0.11, 0.15}, {"the noise band after it", fBand, 12e3, 0.20, 0.38}};
    for (SuppressMethod m : {SuppressMethod::Fixed, SuppressMethod::Adaptive, SuppressMethod::Cancel}) {
        SuppressParams p;
        p.method = (int)m;
        p.attenuationDb = 40;
        const std::vector<cf> y = readAll(Suppressor(q.src, boxes, p), n);
        const std::string name = suppressMethodName(m);
        for (const Part& u : parts) {
            const int64_t a = (int64_t)(u.t0 * kFs), b = (int64_t)(u.t1 * kFs);
            const double d = dB(bandP(y, u.f - u.half, u.f + u.half, a, b)) - dB(bandP(x, u.f - u.half, u.f + u.half, a, b));
            check(std::fabs(d) < 0.5, fmt((name + ": " + u.what + " changes by %.2f dB").c_str(), d));
        }
        // The chirp between the two crossings, dechirped.
        std::complex<double> px = 0, py = 0;
        for (int64_t i = (int64_t)(0.20 * kFs); i < (int64_t)(0.27 * kFs); ++i) {
            const auto c = std::conj(chirp(i / kFs));
            px += std::complex<double>(x[(size_t)i]) * c;
            py += std::complex<double>(y[(size_t)i]) * c;
        }
        const double d = dB(std::norm(py)) - dB(std::norm(px));
        check(d < -25, fmt((name + ": the chirp drops by %.1f dB").c_str(), d));
    }
}

void testExport(const std::string& dir, const std::vector<cf>& x) {
    printf("export\n");
    for (SampleFormat f : {SampleFormat::CF32, SampleFormat::CI16}) {
        const std::string name = formatName(f);
        const std::string in = os::joinPath(dir, std::string("src_").append(name).append(".").append(name));
        writeFile(in, x, f);
        const Source src = openSource(in, f);
        ExtractConfig c;
        c.src = src;
        c.s0 = (int64_t)(0.1 * kFs);
        c.s1 = (int64_t)(0.4 * kFs);
        c.suppress = {kBurstBox};
        c.suppressParams.attenuationDb = 40;
        c.path = os::joinPath(dir, "out_" + name);
        c.overwrite = true;
        ExtractJob job;
        std::string err;
        check(job.start(c, err), std::string(name).append(": the export starts ").append(err));
        while (job.status().active) std::this_thread::sleep_for(std::chrono::milliseconds(5));
        const ExtractJob::Status st = job.status();
        check(st.done && st.error.empty() && st.suppressed == 1, name + ": done, 1 box " + st.error);
        // The file holds what the suppressor reads.
        std::string e2;
        auto out = IqFile::open(st.dataPath, e2);
        if (!out) {
            check(false, "open the export: " + e2);
            continue;
        }
        FormatParams fp;
        fp.fmt = f;
        const int64_t n = c.s1 - c.s0;
        std::vector<cf> got((size_t)n), want((size_t)n), orig((size_t)n);
        out->read(fp, 0, n, got.data());
        Suppressor(src, c.suppress, c.suppressParams).read(c.s0, n, want.data(), [] { return false; });
        src.file->read(src.fp, c.s0, n, orig.data());
        double md = 0;
        for (int64_t i = 0; i < n; ++i) md = std::max(md, (double)std::abs(got[(size_t)i] - want[(size_t)i]));
        check(md < (f == SampleFormat::CI16 ? 1.0 / 32768 : 1e-7), name + fmt(": the samples are the suppressed ones (%.2g)", md));
        // The start, away from the box, is the source's bytes.
        const std::string a = readText(st.dataPath), b = readText(in);
        const size_t bps = (size_t)formatBytesPerSample(f), head = (size_t)(0.05 * kFs) * bps;
        check(a.size() == (size_t)n * bps && a.compare(0, head, b, (size_t)c.s0 * bps, head) == 0,
              name + ": the bytes before the box are the source's");
        const std::string meta = readText(st.metaPath);
        check(meta.find("wvt suppress") != std::string::npos && meta.find("\"suppress\"") != std::string::npos,
              name + ": the metadata has the box as an annotation, and the settings");
        // The annotation is in samples of the new file.
        check(meta.find("\"core:sample_start\": " + std::to_string((int64_t)(0.1 * kFs))) != std::string::npos,
              name + ": the annotation starts at the burst, in the new file's samples");
    }
    ExtractConfig c;
    c.src = openSource(os::joinPath(dir, "burst.cf32"), SampleFormat::CF32);
    c.s0 = 0;
    c.s1 = 1000;
    c.suppress = {kBurstBox};
    c.fullBand = false;
    c.fLo = kFc;
    c.fHi = kFc + 1e5;
    c.path = os::joinPath(dir, "x");
    check(!planExtract(c).err.empty(), "suppression with a band is refused: " + planExtract(c).err);
}
}  // namespace

int main(int argc, char** argv) {
    std::string dir, tmp;
    if (argc > 1) {
        dir = argv[1];
    } else {
        dir = tmp = os::makeTempDir("wvt_suppress_check_");
        if (tmp.empty()) {
            perror("makeTempDir");
            return 1;
        }
    }
    const std::vector<cf> x = makeSignal();
    testRules();
    testJson();
    testSuppressor(dir, x);
    testScan(dir);
    testShape(dir);
    testCrossing(dir);
    testCancel(dir);
    testKurtosis(dir);
    testGap(dir);
    testExport(dir, x);
    if (!tmp.empty()) os::removeDir(tmp);
    printf(failures ? "%d FAILED\n" : "all passed\n", failures);
    return failures ? 1 : 0;
}
