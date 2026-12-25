// Compares the C++ signal processing with its Rust port on random recordings
// and settings. Each result is a list of columns of numbers, and each column
// has its limits: whole numbers must be the same, results of an FFT or a filter
// may differ by its rounding errors. It also measures the time of both.
//
//   parity_dsp [--seconds S] [--seed N] [GROUP...]
//   parity_dsp --bench MILLION_SAMPLES    the times on one large recording
//   parity_dsp --bench 8 audio            only the rows of the audio
//
// The order in which std::sort leaves equal elements is not compared: the C++
// detection is built with stable sorts here (rust/cmake/WvtRust.cmake).
//
// Exit status is nonzero when anything differs.
#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <functional>
#include <numeric>
#include <random>
#include <sstream>
#include <string>
#include <utility>
#include <vector>

#include "audio/audio_dsp.h"
#include "common/os.h"
#include "dsp/analysis.h"
#include "dsp/detect.h"
#include "dsp/engine.h"
#include "dsp/extract.h"
#include "dsp/live_detect.h"
#include "dsp/measure.h"
#include "dsp/suppress.h"
#include "wvt_rust.h"

namespace {
using Clock = std::chrono::steady_clock;
using Column = std::vector<double>;
using Columns = std::vector<Column>;
constexpr double kNan = NAN;

std::mt19937_64 rng;
size_t below(size_t n) { return n ? (size_t)(rng() % n) : 0; }
bool chance(int percent) { return (int)below(100) < percent; }
double uniform(double a, double b) { return std::uniform_real_distribution<double>(a, b)(rng); }
double logUniform(double a, double b) { return std::exp(uniform(std::log(a), std::log(b))); }
template <class T>
T pick(std::initializer_list<T> v) { return v.begin()[below(v.size())]; }
const CancelFn never = [] { return false; };

std::string tmpDir, group;
double seconds = 1.5;
long compared = 0, different = 0;
double cppTime = 0, rustTime = 0;

// The limits of a column. A value agrees when it is within abs, or rel of its
// size. In dB, `floor` leaves out what is that far under the largest value: the
// rounding errors of the FFT. `few`: the part of the values that may differ all
// the same (the phase of a sample near 0 can go either way).
struct Limit {
    double abs = 0, rel = 0, floor = INFINITY, few = 0;
};
constexpr Limit kExact{};
constexpr Limit kDb{2e-3, 0, 110};  // the dB values of an FFT in single precision
Limit within(double abs, double rel = 0, double few = 0) { return {abs, rel, INFINITY, few}; }

struct Expect {
    Columns columns;
    std::vector<Limit> limits;
    std::string error;
    double secs = 0;
    void add(Column c, Limit l) {
        columns.push_back(std::move(c));
        limits.push_back(l);
    }
};
template <class V>
Column column(const V& v) { return Column(v.begin(), v.end()); }

struct Input {
    std::string path;
    Source src;
};

// The difference, or "" when the results agree.
std::string difference(const Expect& e, const Columns& got) {
    char s[300];
    if (e.columns.size() != got.size()) {
        snprintf(s, sizeof s, "%zu columns, Rust has %zu", e.columns.size(), got.size());
        return s;
    }
    for (size_t c = 0; c < got.size(); ++c) {
        const Column &a = e.columns[c], &b = got[c];
        const Limit& l = e.limits[c];
        if (a.size() != b.size()) {
            snprintf(s, sizeof s, "column %zu has %zu values, Rust has %zu", c, a.size(), b.size());
            return s;
        }
        double top = -INFINITY;
        if (std::isfinite(l.floor))
            for (const double v : a) top = std::isfinite(v) ? std::max(top, v) : top;
        size_t bad = 0, first = 0;
        for (size_t i = 0; i < a.size(); ++i) {
            const double x = a[i], y = b[i];
            if (x == y || (std::isnan(x) && std::isnan(y))) continue;
            if (std::abs(x - y) <= l.abs + l.rel * std::abs(x)) continue;
            if (std::max(x, y) < top - l.floor) continue;
            // Nearer the floor, the same error is more dB.
            if (std::isfinite(l.floor) && std::abs(x - y) <= l.abs + 0.5 * std::pow(10.0, (top - l.floor + 25 - std::max(x, y)) / 20)) continue;
            if (!bad++) first = i;
        }
        if ((double)bad > l.few * (double)a.size()) {
            snprintf(s, sizeof s, "column %zu: %zu of %zu values, the first at %zu: C++ %.12g, Rust %.12g", c, bad, a.size(), first,
                     a[first], b[first]);
            return s;
        }
    }
    return {};
}

// `reports`: takes the columns that are not numbers from the answer, and gives their difference.
void compare(const std::string& name, const Input& in, const Column& args, const std::function<void(Expect&)>& cpp,
             const std::function<std::string(Columns&)>& reports = nullptr) {
    Expect e;
    cpp(e);
    std::pair<Columns, double> got;
    wire::Enc q;
    q.all(name, in.path, in.src.fp, in.src.fs, in.src.fc, args);
    std::string answer, diff;
    if (rust::callRaw(rust::Op::Dsp, q.b, answer)) {
        wire::Dec(answer).all(got.first, got.second);
        const std::string other = reports && e.error.empty() ? reports(got.first) : "";
        diff = e.error.empty() ? difference(e, got.first) : "C++ error \"" + e.error + "\", Rust ok";
        if (!other.empty()) diff = other;
    } else if (e.error != answer) {
        diff = "C++ error \"" + e.error + "\", Rust error \"" + answer + "\"";
    }
    ++compared;
    cppTime += e.secs;
    rustTime += got.second;
    if (diff.empty() || ++different > 5) return;
    printf("  [FAIL] %s: %s\n    %s\n    settings:", group.c_str(), name.c_str(), diff.c_str());
    for (size_t i = 0; i < std::min<size_t>(args.size(), 24); ++i) printf(" %.10g", args[i]);
    printf("\n");
}
template <class F>
auto timed(Expect& e, F&& f) {
    const auto t = Clock::now();
    auto r = f();
    e.secs = std::chrono::duration<double>(Clock::now() - t).count();
    return r;
}

// Writes x in the format of `in`, and opens it.
void store(Input& in, const std::vector<cf>& x) {
    const auto n = (int64_t)x.size();
    const SampleFormat fmt = in.src.fp.fmt;
    static int number = 0;
    in.path = os::joinPath(tmpDir, "x" + std::to_string(number++));
    std::vector<uint8_t> raw((size_t)(n * formatBytesPerSample(fmt)));
    encodeSamples(fmt, x.data(), n, raw.data());
    std::ofstream f(in.path, std::ios::binary);
    f.write(std::string((size_t)in.src.fp.headerBytes, 0).data(), in.src.fp.headerBytes);
    f.write((const char*)raw.data(), (std::streamsize)raw.size());
    f.close();
    std::string err;
    in.src.file = IqFile::open(in.path, err);
    if (!in.src.file) {
        printf("cannot open %s: %s\n", in.path.c_str(), err.c_str());
        exit(2);
    }
}
// Tones, a pulsed chirp, FSK and noise, in a random format.
Input recording(int64_t n, SampleFormat fmt, double noise) {
    Input in;
    in.src.fs = pick({1e6, 2.4e6, 48e3, 1.25e8});
    in.src.fc = pick({0.0, 100e6, 2.4e9});
    in.src.fp.fmt = fmt;
    in.src.fp.swapIQ = chance(20);
    in.src.fp.headerBytes = chance(20) ? 100 : 0;
    std::vector<cf> x((size_t)n);
    std::normal_distribution<float> g(0, (float)noise);
    struct Tone {
        double f, a, ph;
    };
    std::vector<Tone> tones;
    for (size_t k = below(4) + 1; k > 0; --k) tones.push_back({uniform(-0.5, 0.5), logUniform(1e-3, 0.25), uniform(0, 6)});
    const double pri = uniform(3000, 9000), pw = uniform(200, 1500), slope = uniform(-2e-4, 2e-4), dev = uniform(0.001, 0.05);
    const double chirpF = uniform(-0.3, 0.3), fskF = uniform(-0.3, 0.3), sps = uniform(8, 60);
    double fsk = 0;
    for (int64_t i = 0; i < n; ++i) {
        std::complex<double> v(g(rng), g(rng));
        for (const Tone& t : tones) v += std::polar(t.a, 2 * M_PI * t.f * (double)i + t.ph);
        const double u = std::fmod((double)i, pri);
        if (u < pw) v += std::polar(0.2, 2 * M_PI * (chirpF * u + slope * u * u / 2));
        fsk += fskF + (((int64_t)((double)i / sps) * 2654435761LL >> 7) & 1 ? dev : -dev);
        v += std::polar(0.05, 2 * M_PI * fsk);
        x[(size_t)i] = cf(v);
    }
    store(in, x);
    return in;
}
// A new recording now and then: they take longer to make than to analyze.
const Input& someRecording() {
    static Input in;
    static int uses = 0;
    if (uses++ % 12 == 0) {
        if (!in.path.empty()) {
            const std::string old = in.path;
            in.src.file.reset();
            os::removeFile(old);
        }
        in = recording(20000 + (int64_t)below(300000), (SampleFormat)below((size_t)SampleFormat::Count), logUniform(1e-3, 1e-1));
    }
    return in;
}
// A part of the recording, now and then past its ends.
void range(const Input& in, int64_t& s0, int64_t& s1) {
    const int64_t n = in.src.file->numSamples(in.src.fp);
    s0 = (int64_t)below((size_t)n / 2);
    s1 = s0 + 1 + (int64_t)below((size_t)(n - s0));
    if (chance(20)) s0 = 0, s1 = n;
    if (chance(10)) s0 -= (int64_t)below(3000);
    if (chance(10)) s1 += (int64_t)below(3000);
}

// --------------------------------------------------------------------------
void waterfallOf(const Input& in, const WaterfallReq& r) {
    compare("waterfall", in,
            {(double)r.s0, (double)r.s1, (double)r.nfft, (double)r.window, r.overlap, (double)r.maxRows, (double)r.minRows, (double)r.maxCols, (double)r.avgPerRow},
            [&](Expect& e) {
                const auto w = timed(e, [&] { return computeWaterfall(r, never); });
                e.add({(double)w->rows, (double)w->cols, (double)w->fftsPerRow}, kExact);
                e.add({w->t0, w->t1, w->f0, w->f1, w->coverage}, within(1e-12, 1e-14));
                e.add(column(w->db), kDb);
                e.add(w->specF, within(1e-12, 1e-14));
                e.add(w->specAvg, kDb);
                e.add(w->specPeak, kDb);
                e.add({w->p5, w->p50, w->p999}, within(5e-3));
            });
}
void waterfalls() {
    const Input& in = someRecording();
    WaterfallReq r;
    r.src = in.src;
    range(in, r.s0, r.s1);
    r.nfft = 1 << (4 + below(11));
    if (chance(5)) r.nfft = 1000;
    r.window = (int)below((size_t)WindowType::Count);
    r.overlap = pick({0.0, 0.5, 0.75, 0.95, 1.5});
    r.maxRows = pick({1, 100, 1024});
    r.minRows = pick({1, 128});
    r.maxCols = pick({10, 256, 2048});
    r.avgPerRow = pick({1, 1, 3, 100});
    waterfallOf(in, r);
}

void demodOf(const Input& in, const DemodReq& r) {
    compare("demod", in,
            {(double)r.s0, (double)r.s1, (double)r.chanEnable, r.chanOffset, r.chanBw, (double)r.taps, (double)r.decim, (double)r.amMode, (double)r.amSmooth,
             (double)r.fmSmooth, (double)r.fmRelative, (double)r.pmMode, (double)r.pmSmooth, (double)r.pmDegrees, (double)r.squelch, r.squelchDb,
             (double)r.maxDense, (double)r.displayPoints},
            [&](Expect& e) {
                const auto d = timed(e, [&] { return computeDemod(r, never); });
                const double fs = d->outRate, unit = r.pmDegrees ? 180 / M_PI : 1;
                e.add({(double)d->decim, (double)d->taps, (double)d->sparse, (double)d->nOut, d->outRate}, kExact);
                e.add({d->amIndex}, within(1e-4, 1e-4));
                // A phase that is wrapped the other way (few) changes the largest value,
                // and the sums a little.
                const double pmTol = (PmMode)r.pmMode == PmMode::Wrapped ? 7 : 1e-2;
                auto stats = [&](const Stats& s, double tol) { e.add({s.min, s.max, s.mean, s.rms}, within(tol, 1e-5)); };
                stats(d->sI, 1e-5);
                stats(d->sAm, r.amMode == (int)AmMode::Decibel ? 0.5 : 1e-3);
                stats(d->sFm, 0.02 * fs);
                stats(d->sPm, pmTol * unit);
                stats(d->sPwr, 0.5);
                e.add({(double)d->sI.n, (double)d->sAm.n, (double)d->sFm.n, (double)d->sPm.n, (double)d->sPwr.n}, within(2, 1e-4));
                const bool sq = r.squelch;
                auto series = [&](const Series& s, double tol) {
                    // Of values that are nearly equal, either can be the largest.
                    e.add(s.t, within(1e-12, 0, 0.1));
                    e.add(s.y, within(tol, 1e-5, sq ? 0.03 : 0.01));
                };
                series(d->i, 1e-5);
                series(d->q, 1e-5);
                series(d->am, r.amMode == (int)AmMode::Decibel ? 0.05 : 1e-3);
                series(d->fm, 1e-3 * fs);
                series(d->pm, 2e-2 * unit);
                series(d->pwr, 0.05);
            });
}
DemodReq demodRequest(const Input& in) {
    DemodReq r;
    r.src = in.src;
    range(in, r.s0, r.s1);
    r.chanEnable = chance(60);
    r.chanOffset = uniform(-0.5, 0.5) * in.src.fs;
    r.chanBw = logUniform(1e-3, 1) * in.src.fs;
    if (chance(20)) r.taps = 1 + (int)below(300);
    if (chance(20)) r.decim = 1 + (int)below(20);
    r.amMode = (int)below(3);
    r.pmMode = (int)below(3);
    r.amSmooth = pick({1, 1, 2, 5, 64});
    r.fmSmooth = pick({1, 1, 2, 5, 64});
    r.pmSmooth = pick({1, 1, 2, 5, 64});
    r.fmRelative = chance(50);
    r.pmDegrees = chance(50);
    r.squelch = chance(30);
    r.squelchDb = uniform(-50, -10);
    r.maxDense = pick({(int64_t)4'000'000, (int64_t)20'000});
    r.displayPoints = pick({50, 500, 3000});
    return r;
}
void demods() {
    const Input& in = someRecording();
    demodOf(in, demodRequest(in));
}

void channelOf(const Input& in, const DemodReq& c, int64_t s, int64_t n, bool threaded) {
    compare("channel", in, {(double)c.chanEnable, c.chanOffset, c.chanBw, (double)c.taps, (double)c.decim, (double)s, (double)n, (double)threaded},
            [&](Expect& e) {
                const ChannelReader rd(in.src, c.chanEnable, c.chanOffset, c.chanBw, c.taps, c.decim);
                std::vector<cf> y((size_t)n);
                const int64_t j = rd.outIndex(s);
                timed(e, [&] { return rd.read(j, n, y.data(), never, threaded); });
                e.add({(double)j, (double)rd.decim(), (double)rd.taps(), rd.rate(), rd.center()}, kExact);
                Column i, q;
                for (const cf& v : y) i.push_back(v.real()), q.push_back(v.imag());
                e.add(i, within(2e-6));
                e.add(q, within(2e-6));
            });
}
void channels() {
    const Input& in = someRecording();
    const DemodReq c = demodRequest(in);
    channelOf(in, c, c.s0, 1 + (int64_t)below(20000), chance(50));
}

void overviewOf(const Input& in, const OverviewReq& r) {
    compare("overview", in, {(double)r.s0, (double)r.s1, (double)r.points}, [&](Expect& e) {
        const auto o = timed(e, [&] { return computeOverview(r, never); });
        e.add(o->t, within(1e-15, 1e-14));
        e.add(o->mean, within(1e-5));
        e.add(o->peak, within(1e-5));
    });
}
void segments() {
    const Input& in = someRecording();
    OverviewReq o;
    o.src = in.src;
    range(in, o.s0, o.s1);
    if (chance(30)) o.s1 = -1;
    o.points = pick({1, 100, 2000, 1000000});
    overviewOf(in, o);
    const double t0 = pick({-1.0, 0.0, uniform(0, 2), 1.0}), t1 = pick({-1.0, 0.0, uniform(0, 2), 1.0});
    const int64_t n = pick({(int64_t)0, (int64_t)below(5'000'000), (int64_t)1'000'000});
    compare("segment", in, {t0, t1, (double)n}, [&](Expect& e) {
        const SegmentRange r = segmentRange(t0, t1, in.src.fs, n);
        if (!r.err.empty()) e.error = "bad: " + r.err;
        else if (!r.warn.empty()) e.error = std::to_string(r.s0) + " " + std::to_string(r.s1) + " " + r.warn;
        else e.add({(double)r.s0, (double)r.s1}, kExact);
    });
}

void append(Column& a, const Column& v) {
    a.push_back((double)v.size());
    a.insert(a.end(), v.begin(), v.end());
}
void filters() {
    const int w = (int)below((size_t)WindowType::Count), n = (int)below(3000), taps = (int)below(400), len = (int)below(50);
    const double cut = uniform(0, 0.5);
    std::vector<float> v(below(500));
    for (float& x : v) x = chance(5) ? NAN : (float)uniform(-1, 1);
    Column args{(double)w, (double)n, (double)taps, cut, (double)len};
    append(args, column(v));
    compare("filter", {}, args, [&](Expect& e) {
        e.add(column(makeWindow((WindowType)w, n)), within(1e-7));
        e.add(column(designLowpass(taps, cut)), within(1e-7));
        movingAverage(v, len);
        e.add(column(v), within(1e-7));
    });
}

void peaks() {
    const size_t n = below(400);
    Column f, db;
    const size_t a = below(n + 1), b = a + below(60);
    for (size_t i = 0; i < n; ++i) {
        f.push_back(1000.0 * (double)i);
        db.push_back(-100 + uniform(-2, 2) + (i >= a && i < b ? 50 + uniform(-5, 5) : 0));
        if (chance(1)) db.back() = pick({kNan, (double)INFINITY, (double)-INFINITY});
    }
    if (chance(5) && !db.empty()) db.pop_back();
    const double lo = uniform(-1e4, 4e5), hi = lo + uniform(0, 4e5), v = uniform(-1e4, 4e5), half = uniform(-1e3, 2e4);
    const double hint = chance(5) ? kNan : uniform(-120, -30), gain = pick({0.0, 1.0, 10.0});
    Column args{lo, hi, v, half, hint, gain};
    append(args, f);
    append(args, db);
    compare("peak", {}, args, [&](Expect& e) {
        e.add({(double)nearestIndex(f, v), (double)snapIndex(f, db, v, half, hint, gain)}, kExact);
        const PeakBand p = peakBand(f, db, lo, hi);
        if (p.found) e.add({p.peakHz}, kExact);
        if (p.signal) e.add({p.lo, p.hi}, kExact);
    });
}

// A made-up spectrogram: noise, carriers, bursts and chirps.
Column spectrogram(int rows, int cols, int ffts) {
    Column c((size_t)rows * (size_t)cols);
    std::gamma_distribution<double> g(ffts, 1e-6 / ffts);
    for (double& v : c) v = g(rng);
    for (size_t k = below(8); k > 0; --k) {
        const int r0 = (int)below((size_t)rows), r1 = std::min(rows, r0 + 1 + (int)below((size_t)rows)), w = 1 + (int)below(20);
        double at = uniform(0, cols);
        const double v = chance(50) ? 0 : uniform(-2, 2), p = logUniform(1e-5, 1e-1);
        for (int r = r0; r < r1; ++r, at += v)
            for (int b = 0; b < w; ++b)
                if (const int x = (int)at + b; x >= 0 && x < cols && !chance(3)) c[(size_t)r * (size_t)cols + (size_t)x] += p * uniform(0.3, 1);
    }
    return c;
}
void groupings() {
    DetectGrid g;
    g.rows = 1 + (int64_t)below(500);
    g.nfft = 16 << below(6);
    const int ffts = pick({1, 2, 4, 16});
    g.cell = spectrogram((int)g.rows, g.nfft, ffts);
    DetectGroupParams p;
    p.ka = chance(50) ? 0 : (int)below((size_t)g.nfft / 2);
    p.kb = chance(50) ? g.nfft : p.ka + 1 + (int)below((size_t)(g.nfft - p.ka));
    p.thr = 1e-6 * logUniform(2, 30);
    p.gapRows = (int64_t)below(6);
    p.gapBins = 1 + (int)below(5);
    p.maxRuns = chance(5) ? 100 : 1 << 20;
    Column args{(double)p.ka, (double)p.kb, p.thr, (double)p.gapRows, (double)p.gapBins, (double)p.maxRuns, (double)g.nfft, (double)ffts};
    append(args, g.cell);
    compare("groups", {}, args, [&](Expect& e) {
        e.add({detectNoiseFloor(g, p.ka, p.kb, ffts)}, within(0, 1e-12));
        DetectRes d;
        detectImage(g, d);
        e.add({(double)d.imgW, (double)d.imgH}, kExact);
        e.add(column(d.img), within(1e-5));
        std::vector<DetectGroup> out;
        std::vector<int> owner;
        const auto st = timed(e, [&] { return detectGroups(g, p, never, out, &owner); });
        if (st == DetectGroupStatus::TooManyCells) return e.add({-1}, kExact);
        for (const DetectGroup& o : out) {
            if (!o.cells) continue;
            int a = 0, b = 0;
            o.band(a, b);
            e.add({(double)o.r0, (double)o.r1, (double)o.k0, (double)o.k1, (double)a, (double)b, (double)o.cells, o.sum, o.sumK, o.peak}, within(0, 1e-12));
        }
        e.add(column(owner), kExact);
    });
}

void lives() {
    const int cols = 32 << below(4), rows = 5 + (int)below(500), ffts = pick({1, 4, 16}), every = 1 + (int)below(60), keep = (int)below(700);
    Input in;
    in.src.fs = 1e6;
    in.src.fc = 1e8;
    LiveDetectParams p;
    p.thresholdDb = uniform(3, 20);
    p.minBwHz = chance(30) ? uniform(0, 1e5) : 0;
    p.minDurS = chance(30) ? uniform(0, 0.1) : 0;
    p.gapS = chance(30) ? uniform(0, 0.02) : 0;
    const double lo = chance(50) ? 0 : uniform(9.94e7, 1.006e8), hi = chance(50) ? 1e12 : lo + uniform(0, 1e6);
    const Column cells = spectrogram(rows, cols, ffts);
    Column args{p.thresholdDb, p.minBwHz, p.minDurS, p.gapS, (double)cols, (double)rows, (double)ffts, (double)every, (double)keep, lo, hi};
    append(args, cells);
    compare("live", in, args, [&](Expect& e) {
        LiveDetector d;
        const std::vector<float> lin(cells.begin(), cells.end());
        for (int r = 0; r < rows; ++r) {
            d.add(&lin[(size_t)r * (size_t)cols], cols, in.src.fc - in.src.fs / 2, in.src.fc + in.src.fs / 2, r * 1000, r * 1000 + 1000, ffts);
            if ((r + 1) % every) continue;
            d.update(p, in.src.fs, lo, hi, keep);
            e.add({d.noiseDb(), (double)d.tooMany(), (double)d.signals().size()}, within(1e-9));
            for (const LiveSignal& s : d.signals())
                e.add({(double)s.r0, (double)s.r1, (double)s.s0, (double)s.s1, s.fLo, s.fHi, s.fCenter, s.peakDb, s.snrDb, (double)s.active, (double)s.startKnown},
                      within(1e-9, 1e-12));
        }
    });
}

// --------------------------------------------------------------------------
// Suppression and export
// --------------------------------------------------------------------------
SuppressParams suppressParams() {
    SuppressParams p;
    p.method = (int)below(3);
    p.attenuationDb = pick({0.0, 20.0, 40.0, 40.0, 200.0});
    p.noiseFill = chance(30);
    if (chance(40)) p.nfft = 64 << below(8);
    p.shaped = chance(70);
    p.interpolate = chance(40);
    return p;
}
// Margins and ramps that fit the rate.
void soften(SuppressParams& p, double fs) {
    if (chance(30)) p.marginS = uniform(0, 500) / fs;
    if (chance(30)) p.marginHz = uniform(0, 0.05) * fs;
    if (chance(30)) p.rampS = uniform(1, 2000) / fs;
    if (chance(30)) p.rampHz = uniform(1e-3, 0.05) * fs;
}
void add(Column& a, const SuppressParams& p) {
    for (const double v : {(double)p.method, p.attenuationDb, p.marginS, p.marginHz, p.rampS, p.rampHz, (double)p.noiseFill, (double)p.nfft,
                           (double)p.shaped, (double)p.interpolate})
        a.push_back(v);
}
std::vector<SuppressBox> someBoxes(const Source& src, int64_t s0, int64_t s1) {
    std::vector<SuppressBox> out;
    for (size_t k = 1 + below(4); k > 0; --k) {
        SuppressBox b;
        const double n = logUniform(50, 1e5), bw = logUniform(1e-3, 1) * src.fs;
        b.t0 = uniform((double)s0 - 1000, (double)s1) / src.fs;
        b.t1 = b.t0 + n / src.fs;
        b.fLo = src.fc + uniform(-0.5, 0.5) * src.fs - bw / 2;
        b.fHi = b.fLo + bw;
        if (chance(20)) b.fLo = src.fc - src.fs / 2, b.fHi = src.fc + src.fs / 2, b.t1 = b.t0 + uniform(20, 3000) / src.fs;
        out.push_back(b);
    }
    return out;
}
void add(Column& a, const std::vector<SuppressBox>& boxes) {
    a.push_back((double)boxes.size());
    for (const SuppressBox& b : boxes) a.insert(a.end(), {b.t0, b.t1, b.fLo, b.fHi});
}
void suppressOf(const Input& in, const SuppressParams& p, const std::vector<SuppressBox>& boxes, int64_t s0, int64_t n) {
    Column args;
    add(args, p);
    add(args, boxes);
    args.insert(args.end(), {(double)s0, (double)n});
    compare("suppress", in, args, [&](Expect& e) {
        std::vector<cf> y((size_t)n);
        std::unique_ptr<Suppressor> s;
        timed(e, [&] {
            s = std::make_unique<Suppressor>(in.src, boxes, p, never);
            return s->read(s0, n, y.data(), never);
        });
        e.add({(double)s->nfft(), (double)s->touches(s0, n), (double)s->boxesIn(s0, s0 + n)}, kExact);
        e.add({(double)s->framesChanged()}, kExact);
        Column c, f, a, i, q;
        for (const SuppressTone& t : s->tones()) c.push_back((double)t.c), f.push_back(t.f), a.push_back(std::hypot(t.re, t.im));
        e.add(c, kExact);
        e.add(f, within(1e-5 * in.src.fs, 0, 0.02));
        e.add(a, within(1e-4, 0, 0.02));
        for (const cf& v : y) i.push_back(v.real()), q.push_back(v.imag());
        e.add(i, within(1e-5, 1e-5));
        e.add(q, within(1e-5, 1e-5));
    });
}
void suppressions() {
    const Input& in = someRecording();
    int64_t s0, s1;
    range(in, s0, s1);
    SuppressParams p = suppressParams();
    soften(p, in.src.fs);
    suppressOf(in, p, someBoxes(in.src, s0, s1), s0, s1 - s0);
}

void scanOf(const Input& in, const SuppressScanReq& r, const SuppressParams& p) {
    Column args{(double)r.s0, (double)r.s1, r.bandLo, r.bandHi, (double)r.detect.nfft, (double)r.detect.window, r.detect.resolutionS,
                r.detect.thresholdDb, r.detect.gapS, r.detect.gapHz};
    add(args, p);
    compare("scan", in, args, [&](Expect& e) {
        const auto s = timed(e, [&] { return suppressScan(r, never); });
        if (!s->err.empty()) {
            e.error = s->err;
            return;
        }
        const DetectRes& d = s->detect;
        e.add({(double)d.nfft, (double)d.fftsPerRow, (double)d.rows, (double)d.sig.size()}, kExact);
        e.add({d.tLo, d.tHi, d.fLo, d.fHi, d.searchLo, d.searchHi, d.rbwHz, d.rowS}, within(1e-12, 1e-12));
        e.add({d.noiseDb, d.thresholdDb, d.dispLo, d.dispHi}, within(1e-2));
        e.add(column(d.img), kDb);
        for (size_t i = 0; i < d.sig.size(); ++i) {
            const Detection& u = d.sig[i];
            const SuppressShape& h = *s->shapes[i];
            e.add({u.t0, u.t1, u.fLo, u.fHi, (double)u.cells, (double)h.rows, (double)h.bins, h.t0, h.f0}, within(1e-12, 1e-12));
            // The weights of the center are cells in single precision: a part of a bin.
            e.add({u.fCenter}, within(1e-2 + 1e-6 * d.rbwHz, 1e-9));
            e.add({u.powerDb, u.peakDb, u.snrDb, h.sk}, within(1e-2, 1e-9));
            e.add(column(h.on), kExact);
        }
        SuppressRenderReq q;
        q.scan = r;
        q.geom = s->geom;
        q.boxes = suppressBoxes(d.sig, {}, s->shapes);
        q.params = p;
        std::vector<float> after;
        suppressPreview(d, suppressMask(q.boxes, p, in.src.fs), p, after);
        e.add(column(after), kDb);
        const double scanned = e.secs;
        const auto o = timed(e, [&] { return suppressRender(q, never); });
        e.secs += scanned;
        e.add(column(o->img), Limit{0.05, 0, 80, 1e-3});
        // The edges of the boxes are on the grid of the bins: a whole line of cells
        // can be on either side of the limit.
        e.add({(double)o->inCells, (double)o->outCells}, within(64, 0.02));
        e.add({o->inChangeDb, o->inOverNoiseDb, o->outChangeDb, o->outMaxDb, o->noiseDb}, within(0.05));
    });
}
void scans() {
    const Input& in = someRecording();
    SuppressScanReq r;
    r.src = in.src;
    range(in, r.s0, r.s1);
    if (chance(5)) r.s1 = r.s0 + 100;
    if (chance(40)) {
        r.bandLo = in.src.fc + uniform(-0.6, 0.4) * in.src.fs;
        r.bandHi = r.bandLo + uniform(0, 0.8) * in.src.fs;
    }
    r.detect.nfft = 64 << below(7);
    r.detect.window = (int)below((size_t)WindowType::Count);
    r.detect.resolutionS = chance(30) ? uniform(0, 5000) / in.src.fs : 0;
    // Far from the noise: a cell at the threshold can go either way.
    r.detect.thresholdDb = uniform(14, 30);
    if (chance(30)) r.detect.gapS = uniform(0, 5000) / in.src.fs;
    if (chance(30)) r.detect.gapHz = uniform(0, 0.02) * in.src.fs;
    SuppressParams p = suppressParams();
    soften(p, in.src.fs);
    scanOf(in, r, p);
}

// The settings as text: written by C++, some with a part changed.
void settings() {
    DetectParams d;
    SuppressRules r;
    SuppressParams p = suppressParams();
    soften(p, 1e6);
    d.nfft = 64 << below(9);
    d.window = (int)below((size_t)WindowType::Count);
    d.autoThreshold = chance(50);
    d.thresholdDb = uniform(-100, 30);
    d.minBwHz = pick({0.0, uniform(0, 1e5)});
    for (SuppressRange* g : {&r.freq, &r.bw, &r.dur, &r.power, &r.snr, &r.time, &r.sk})
        if (chance(50)) *g = {true, uniform(-10, 10), uniform(8, 20)};
    std::string text = suppressToJson(d, r, p);
    if (chance(60)) {
        // Another value in place of one of the values.
        std::vector<size_t> at;
        for (size_t i = 0; i + 1 < text.size(); ++i)
            if (text[i] == ':') at.push_back(i + 2);
        const size_t a = at[below(at.size())], b = text.find_first_of(",}", a);
        text.replace(a, b - a, pick<const char*>({"-1", "0", "1000", "1e999", "null", "true", "\"auto\"", "\"full\"", "\"x\"", "[]", "{}", "2048.5", "1e301"}));
    } else if (chance(20)) {
        text.replace(text.find("\"rules\": {") + 10, 0, "\"colour\": 1, ");
    }
    compare("settings " + text, {}, {}, [&](Expect& e) {
        JsonValue v;
        DetectParams dd;
        SuppressRules rr;
        SuppressParams pp;
        e.error.clear();
        if (parseJson(text, v, e.error) && suppressFromJson(v, dd, rr, pp, e.error)) e.error = suppressToJson(dd, rr, pp);
    });
}

std::string contents(const std::string& path) {
    std::ifstream f(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(f), {}};
}
void failure(const std::string& what) {
    if (++different <= 5) printf("  [FAIL] %s: %s\n", group.c_str(), what.c_str());
}
void extracts() {
    const Input& in = someRecording();
    ExtractConfig c;
    c.src = in.src;
    range(in, c.s0, c.s1);
    const int64_t n = in.src.file->numSamples(in.src.fp);
    if (chance(90)) c.s0 = std::max<int64_t>(c.s0, 0), c.s1 = std::min(c.s1, n);
    if (chance(10)) c.limit0 = (int64_t)below(1000), c.limit1 = n - (int64_t)below(1000);
    c.fullBand = chance(50);
    const double lo = uniform(-0.55, 0.4), bw = logUniform(1e-3, 1);
    c.fLo = in.src.fc + lo * in.src.fs;
    c.fHi = c.fLo + std::min(bw, chance(90) ? 0.5 - lo : 2) * in.src.fs;
    c.ci16 = chance(50);
    c.container = (FileContainer)below(3);
    c.blue.framed = chance(50);
    c.blue.frame = 1 + (int)below(5000);
    c.sourceStart = chance(50) ? 1.7e9 + uniform(0, 1e6) : 0;
    c.overwrite = true;
    c.suppressParams = suppressParams();
    soften(c.suppressParams, in.src.fs);
    // Cancel is compared in the group suppress.
    if (c.suppressParams.method == (int)SuppressMethod::Cancel) c.suppressParams.method = 0;
    if (chance(c.fullBand ? 50 : 5)) c.suppress = someBoxes(in.src, c.s0, c.s1);
    // The same name in two folders, so that the metadata is the same.
    const std::string name = pick<const char*>({"out", "out.cf32", "out.tmp", "OUT.SIGMF-DATA"});
    const std::string rustDir = os::joinPath(tmpDir, "rust"), cppDir = os::joinPath(tmpDir, "cpp");
    std::filesystem::create_directories(rustDir);
    std::filesystem::create_directories(cppDir);
    c.path = os::joinPath(cppDir, name);
    Column args{(double)c.s0, (double)c.s1, (double)c.limit0, (double)c.limit1, (double)!c.fullBand, c.fLo, c.fHi, (double)c.ci16, (double)c.container,
                (double)(c.blue.framed ? c.blue.frame : 0), (double)c.overwrite, c.sourceStart};
    add(args, c.suppressParams);
    add(args, c.suppress);
    ExtractPlan p;
    compare("extract " + os::joinPath(rustDir, name), in, args, [&](Expect& e) {
        p = planExtract(c);
        ExtractJob job;
        if (!p.err.empty() || !job.start(c, e.error)) {
            e.error = p.err.empty() ? e.error : p.err;
            return;
        }
        const auto s = timed(e, [&] {
            while (job.status().active) std::this_thread::sleep_for(std::chrono::microseconds(200));
            return job.status();
        });
        e.error = s.error;
        e.add({p.bw, p.center, p.offset, (double)p.decim, (double)p.taps, p.cutoff, p.rate, p.bytes}, kExact);
        e.add({(double)p.exists}, kExact);
        e.add({(double)s.done, (double)s.samples, (double)s.bytes, (double)s.suppressed}, kExact);
        e.add({(double)s.clipped}, within(2, 1e-3));
    });
    if (!p.err.empty()) return;
    // The files: the same bytes in a copy; values that a filter or an FFT changed may
    // differ in their last bits.
    auto rustPath = [&](const std::string& f) { return os::joinPath(rustDir, os::baseName(f)); };
    if (!p.metaPath.empty() && contents(p.metaPath) != contents(rustPath(p.metaPath))) failure("the metadata differs");
    const std::string a = contents(p.dataPath), b = contents(rustPath(p.dataPath));
    if (a.size() != b.size()) return failure("the data files have other sizes");
    if (a == b) return;
    if (c.fullBand && c.suppress.empty()) return failure("the copies differ");
    FormatParams fp;
    applyMeta(guessMeta(p.dataPath), fp);
    fp.fmt = fileSampleFormat(c.container, p.fmt);
    std::string err;
    const auto fa = IqFile::open(p.dataPath, err), fb = IqFile::open(rustPath(p.dataPath), err);
    std::vector<cf> x((size_t)p.samples), y((size_t)p.samples);
    fa->read(fp, 0, p.samples, x.data());
    fb->read(fp, 0, p.samples, y.data());
    float most = 0;
    for (size_t i = 0; i < x.size(); ++i) most = std::max(most, std::abs(x[i] - y[i]));
    // One step of the integer formats.
    const float step = fp.fmt == SampleFormat::CI8 || fp.fmt == SampleFormat::CU8 ? 1.0f / 127 : 1.0f / 32768;
    if (most > step * 1.5f) failure("the samples differ by " + std::to_string(most));
}
void names() {
    const std::string name = std::string("/d/") + pick<const char*>({"", "x", "a_", "100MHz"}) + pick<const char*>({"_2.4MSps", "_1e6sps", " 48 kS/s", ""}) +
                             pick<const char*>({"_915MHz", "_2.4 GHz", "_5hz", ""}) + pick<const char*>({".cs16", ".CF32", ".sigmf-data", ".txt", ""});
    const double t0 = uniform(0, 10), fc = pick({0.0, 100e6, uniform(0, 6e9)}), fs = pick({1e6, 999999.0, logUniform(10, 1e9)});
    compare("default_path " + name, {}, {t0, fc, fs}, [&](Expect& e) { e.error = defaultExtractPath(name, t0, fc, fs); });
}

// --------------------------------------------------------------------------
// Analysis
// --------------------------------------------------------------------------
// Writes the members of a result as columns, or reads them back from the columns
// of Rust: `visit` lists them once for both.
struct Visitor {
    Expect* write = nullptr;
    const Columns* read = nullptr;
    bool locked = true;  // the timing loop of the demodulation
    size_t at = 0;
    Column next() { return at < read->size() ? (*read)[at++] : Column{}; }
    // Single values in one column.
    template <class... T>
    void row(Limit l, T&... x) {
        if (write) return write->add({(double)x...}, l);
        Column c = next();
        c.resize(sizeof...(x));
        size_t i = 0;
        ((x = (T)c[i++]), ...);
    }
    template <class T>
    void list(Limit l, std::vector<T>& v) {
        if (write) return write->add(Column(v.begin(), v.end()), l);
        const Column c = next();
        v.clear();
        for (const double x : c) v.push_back((T)x);
    }
    void text(std::string& s) {
        std::vector<unsigned char> v(s.begin(), s.end());
        list(kExact, v);
        s.assign(v.begin(), v.end());
    }
    // One member of each item.
    template <class S, class T>
    void member(Limit l, std::vector<S>& v, T S::*m) {
        std::vector<T> c;
        for (const S& x : v) c.push_back(x.*m);
        list(l, c);
        v.resize(c.size());
        for (size_t i = 0; i < c.size(); ++i) v[i].*m = c[i];
    }
};

void visit(Visitor& v, AnaRes& r) {
    v.row(within(1e-9, 1e-14), r.rate, r.center, r.wanted, r.used, r.t0);
    const double rate = r.rate;
    const Limit axis = within(1e-9, 1e-12), level = within(0.01, 1e-6), hz = within(1e-6 * rate, 1e-12), at = within(0.02 / rate, 1e-12);
    switch (r.req.kind) {
    case AnaKind::Measure: {
        MeasureRes& m = r.measure;
        const double bin = 1.01 * rate / r.req.measure.nfft;
        // In the stop band of the channel filter there is only the error of the FFT.
        v.row(level, m.meanDb, m.peakDb, m.paprDb);
        v.row(m.noiseDb < -110 ? within(3) : level, m.noiseDb, m.snrDb);
        v.row(within(1e-6), m.dcI, m.dcQ);
        v.row(within(0.1), m.dcDb, m.gainImbDb, m.phaseImbDeg);
        v.row(hz, m.carrierHz, m.centroidHz, m.rbwHz);
        v.row(within(2 * bin), m.obwHz, m.obwLo, m.obwHi, m.bw26Hz, m.bw26Lo, m.bw26Hi);
        v.list(axis, m.f);
        v.list(kDb, m.psdDb);
        break;
    }
    case AnaKind::Spectrum: {
        SpectrumRes& s = r.spectrum;
        v.row(kExact, s.averages);
        v.row(level, s.rbwHz, s.totalDb);
        v.list(axis, s.f);
        v.list(kDb, s.avgDb);
        v.list(kDb, s.maxDb);
        v.list({0.1, 0, 90, 1e-3}, s.minDb);
        auto real = [&](double db) { return db < -110 ? within(3) : level; };
        if (r.req.spectrum.band) {
            const Limit lo = real(s.bandDb + s.acprLoDb), hi = real(s.bandDb + s.acprHiDb);
            v.row(real(s.bandDb), s.bandDb);
            v.row(real(s.bandDb).abs > lo.abs ? within(3) : lo, s.acprLoDb);
            v.row(real(s.bandDb).abs > hi.abs ? within(3) : hi, s.acprHiDb);
        }
        DensityImage& d = s.density;
        v.row(kExact, d.cols, d.levels);
        if (d.cols > 0) {
            v.row(axis, d.f0, d.f1, d.db0, d.step, d.ffts);
            v.list(within(1.01 / std::max(1.0, (double)d.ffts), 0, 0.01), d.frac);
        }
        break;
    }
    case AnaKind::Histogram: {
        HistogramRes& h = r.hist;
        for (Histogram& g : h.h) {
            v.row(within(2e-6 * std::max(1.0, rate), 1e-4), g.lo, g.hi, g.mean, g.stdev);
            v.list(within(4, 0.05, 0.01), g.counts);
        }
        v.row(within(0.0501), h.papr1e2, h.papr1e3, h.papr1e4, h.peakDb);
        v.list(kExact, h.ccdfDb);
        v.list(within(1e-3), h.ccdfProb);
        break;
    }
    case AnaKind::Constellation: {
        ConstellationRes& c = r.cons;
        v.row(kExact, c.bins);
        v.row(hz, c.removedHz);
        v.row(within(1e-6, 1e-4), c.scale, c.extent, c.rmsMag, c.magStdev);
        v.list(within(2, 0.1, 0.01), c.density);
        v.list(within(2e-3, 2e-3), c.xs);
        v.list(within(2e-3, 2e-3), c.ys);
        break;
    }
    case AnaKind::Pulses: {
        PulseRes& p = r.pulse;
        v.row(kExact, p.truncated);
        v.row(level, p.noiseDb, p.thresholdDb);
        v.row(at, p.meanWidth, p.meanPri);
        v.row(within(1e-4), p.dutyCycle);
        const Limit edge = within(0.02 / rate, 1e-9, 0.01);
        v.member(edge, p.pulses, &Pulse::toa);
        v.member(edge, p.pulses, &Pulse::width);
        v.member(edge, p.pulses, &Pulse::pri);
        v.member(within(0.02, 0, 0.01), p.pulses, &Pulse::peakDb);
        v.member(within(0.02, 0, 0.01), p.pulses, &Pulse::meanDb);
        v.member(within(1e-3 * rate, 0, 0.01), p.pulses, &Pulse::freqHz);
        v.member(within(1e-6 * rate * rate, 0.02, 0.02), p.pulses, &Pulse::chirpHzPerS);
        v.member(within(0.05 / rate, 1e-3, 0.02), p.pulses, &Pulse::rise);
        v.member(within(0.05 / rate, 1e-3, 0.02), p.pulses, &Pulse::fall);
        v.list(at, p.priGroups);
        v.list(axis, p.overlayT);
        size_t rows = p.overlayDb.size();
        v.row(kExact, rows);
        p.overlayDb.resize(rows);
        for (auto& o : p.overlayDb) v.list({0.05, 0, 80, 0.01}, o);
        break;
    }
    case AnaKind::Correlation: {
        CorrelationRes& c = r.corr;
        c.search = r.req.corr.search;
        if (c.search) v.row(axis, c.tmplLen, c.truncated);
        v.list(axis, c.x);
        v.list(within(1e-3), c.y);
        v.member(within(1e-9, 1e-12, 0.05), c.peaks, &CorrPeak::x);
        v.member(within(1e-3), c.peaks, &CorrPeak::v);
        break;
    }
    case AnaKind::Symbols: {
        SymbolRes& s = r.sym;
        v.row(hz, s.estRate, s.rate);
        v.row(within(0.05 / rate), s.estT0, s.t0);
        v.row(level, s.lineSnrDb, s.powPeakDb);
        v.list(axis, s.lineF);
        v.list({0.05, 0, 90, 1e-3}, s.lineDb);
        v.list(axis, s.powF);
        v.list({0.05, 0, 90, 1e-3}, s.powDb);
        v.row(hz, s.powPeakHz, s.powCarrierHz);
        v.list(axis, s.traceT);
        const bool fm = r.req.sym.trace == (int)SymTrace::FM;
        const Limit y = within((fm ? 1e-3 * rate : 1e-3), 0, 0.01);
        v.list(y, s.traceY);
        v.list(within(0.05 / rate), s.symT);
        v.list(within(fm ? 5e-3 * rate : 5e-3, 0, 0.03), s.symV);
        v.row(kExact, s.eyeW, s.eyeH);
        v.row(within(fm ? 1e-3 * rate : 1e-3), s.eyeLo, s.eyeHi);
        v.list(within(4, 0.2, 0.02), s.eye);
        break;
    }
    case AnaKind::Cyclo: {
        CycloRes& c = r.cyclo;
        c.aLo = -rate, c.aHi = rate, c.fLo = -rate / 2, c.fHi = rate / 2;
        v.row(kExact, c.na, c.nf, c.np, c.p, c.l, c.samples);
        v.list({0.02, 0, 70, 1e-4}, c.db);
        v.list(axis, c.alpha);
        v.list({0.02, 0, 70, 1e-4}, c.profileDb);
        v.member(axis, c.peaks, &CorrPeak::x);
        v.member(within(0.02), c.peaks, &CorrPeak::v);
        break;
    }
    case AnaKind::Demod: {
        DigitalRes& d = r.digital;
        const bool fsk = r.req.digital.mode == (int)DemodMode::FSK;
        if (v.write && !v.locked) d.truncated = false;
        v.row(kExact, d.bitsPerSymbol, d.firstBitSymbol, d.truncated);
        v.row(hz, d.rate, d.carrierHz);
        v.row(within(fsk ? 1e-4 * rate : 1e-4), d.threshold);
        SymbolError& e = d.error;
        if (v.write && !v.locked) {  // the number of symbols can differ too
            d.symT.clear(), d.soft.clear(), d.softQ.clear(), d.bits.clear(), d.periods.clear();
            e = {};
        }
        v.list(within(0.05 / rate, 0, 0.01), d.symT);
        v.list(within(fsk ? 2e-3 * rate : 2e-3, 0, 0.01), d.soft);
        v.list(within(2e-3, 0, 0.01), d.softQ);
        v.list(within(0, 0, 0.002), d.bits);
        v.list(within(0.01, 0, 0.01), e.evm);
        v.list(within(0.01, 0, 0.01), e.mag);
        v.list(within(0.01, 0, 0.01), e.ph);
        if (!e.evm.empty()) {
            v.row(within(0.01, 1e-3), e.evmRms, e.evmPeak, e.magRms, e.phRms, e.scale);
            v.row(kExact, e.peakAt, e.unsure);
        }
        v.member(kExact, d.periods, &BitPeriod::len);
        v.member(within(1e-3), d.periods, &BitPeriod::score);
        break;
    }
    case AnaKind::Detect: {
        DetectRes& d = r.detect;
        v.row(kExact, d.truncated, d.fftsPerRow, d.rows, d.nfft);
        v.row(level, d.noiseDb, d.thresholdDb, d.dispLo, d.dispHi);
        v.row(axis, d.rbwHz, d.rowS, d.searchLo, d.searchHi, d.tLo, d.tHi, d.fLo, d.fHi);
        for (double Detection::*m : {&Detection::t0, &Detection::t1, &Detection::fLo, &Detection::fHi}) v.member(axis, d.sig, m);
        v.member(hz, d.sig, &Detection::fCenter);
        for (double Detection::*m : {&Detection::powerDb, &Detection::peakDb, &Detection::snrDb}) v.member(level, d.sig, m);
        v.member(kExact, d.sig, &Detection::cells);
        v.row(kExact, d.imgW, d.imgH);
        v.list(kDb, d.img);
        break;
    }
    case AnaKind::PhaseNoise: {
        PhaseNoiseRes& p = r.phase;
        v.row(within(1e-6 * rate, 1e-6), p.carrierHz, p.driftHzS);
        v.row(within(1e-6 * rate, 1e-9), p.fLo, p.fHi, p.intLo, p.intHi);
        v.row(within(1e-15, 1e-3), p.rmsRad, p.jitterS);
        v.list(within(1e-6, 1e-6), p.f);
        v.list(within(0.05), p.l);
        v.member(within(0, 1e-12), p.decades, &PhaseSpur::f);
        v.member(within(0.05), p.decades, &PhaseSpur::dbc);
        v.member(within(1e-6 * rate, 1e-4), p.spurs, &PhaseSpur::f);
        v.member(within(0.05), p.spurs, &PhaseSpur::dbc);
        v.text(p.warn);
        break;
    }
    case AnaKind::RangeDoppler: {
        RangeDopplerRes& d = r.rdop;
        v.row(kExact, d.pulses, d.pulsesFound, d.weaker, d.imgW, d.imgH);
        v.row(within(0.02 / rate, 1e-7), d.pri, d.prf, d.firstPulse, d.refLen, d.fc);
        v.row(within(1e-9, 1e-7), d.delayLo, d.delayHi, d.dopplerStep);
        v.row(within(0.02), d.peakDb, d.floorDb);
        v.list({0.05, 0, 60, 1e-3}, d.img);
        v.member(within(0.1 / rate), d.points, &RdPoint::delayS);
        v.member(within(0.1 / rate * kLightSpeed), d.points, &RdPoint::rangeM);
        v.member(within(1e-6 * rate, 1e-3), d.points, &RdPoint::dopplerHz);
        v.member(within(1e-6 * rate, 1e-3), d.points, &RdPoint::speedMps);
        v.member(within(0.05), d.points, &RdPoint::db);
        v.text(d.warn);
        break;
    }
    default: break;
    }
}

std::string number(double v) {
    char s[40];
    snprintf(s, sizeof s, "%.12g", v);
    return s;
}
// Without the rows of the density that have only the error of the FFT in them.
void dropNoise(AnaRes& r) {
    DensityImage& d = r.spectrum.density;
    int k = 0;
    while (k < d.levels && d.db0 + k * d.step < -110) ++k;
    d.frac.erase(d.frac.begin(), d.frac.begin() + (ptrdiff_t)k * d.cols);
    d.levels -= k;
    d.db0 += k * d.step;
}
// Without symbols to lock on, the timing loop doubles a rounding error every few symbols:
// then C++ does not agree with itself after a change of 1e-6 in the gain (about
// the rounding of the samples).
bool loopLocks(AnaReq q, const DigitalRes& d) {
    q.digital.loopGain *= 1 + 1e-6;
    const auto other = computeAnalysis(q, never);
    const auto &a = d.symT, &b = other->digital.symT;
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); ++i)
        if (std::abs(a[i] - b[i]) > 1e-4 / d.rate) return false;
    return true;
}
// The points come strongest first, so equal ones can change places, and the weakest one can
// be just over the limit: how many of a have no partner in b.
size_t unmatched(const std::vector<RdPoint>& a, const std::vector<RdPoint>& b, double rate) {
    return (size_t)std::count_if(a.begin(), a.end(), [&](const RdPoint& p) {
        return std::none_of(b.begin(), b.end(), [&](const RdPoint& o) {
            return std::abs(p.delayS - o.delayS) < 0.1 / rate && std::abs(p.dopplerHz - o.dopplerHz) < 1e-6 * rate + 1e-3 * std::abs(p.dopplerHz) &&
                   std::abs(p.db - o.db) < 0.05;
        });
    });
}
// C++ cuts a line of the text report at 1023 bytes (many PRI groups); Rust does not.
std::string cutLines(const std::string& s) {
    std::string out;
    std::istringstream in(s);
    for (std::string l; std::getline(in, l);) out += (s.compare(0, 1, "#") ? l : l.substr(0, 1023)) + "\n";
    return out;
}
// `reports`: compares the text and the JSON too, byte for byte, of the numbers that Rust calculated.
void analysisOf(const Input& in, AnaReq q, const std::string& options, bool reports) {
    const AnaRegion& g = q.reg;
    Column args{(double)q.kind, (double)g.s0, (double)g.s1, (double)g.chanEnable, g.chanOffset, g.chanBw, (double)g.taps, (double)g.decim, (double)g.maxSamples,
                q.cons.symbolRate, q.cons.symbolT0, (double)q.cons.normalize, (double)q.pulse.maxPulses, (double)q.pulse.overlayPulses, (double)q.corr.maxHits,
                q.sym.minRate, q.sym.maxRate, (double)q.sym.eyeSymbols, (double)q.sym.eyeBins, (double)q.digital.maxSymbols, (double)q.detect.maxRows,
                (double)q.detect.maxSignals, (double)reports};
    append(args, Column(q.rdop.gaps.begin(), q.rdop.gaps.end()));
    std::string bad;
    anaSetOptions(q, options, bad);
    bool locked = true;
    std::vector<RdPoint> points;
    compare("analysis " + options, in, args,
            [&](Expect& e) {
                e.error = bad;
                if (!bad.empty()) return;
                const auto r = timed(e, [&] { return computeAnalysis(q, never); });
                if (!r->err.empty() || !r->corr.err.empty()) e.error = analysisReport(*r) + analysisReportJson(*r);
                else {
                    if (q.kind == AnaKind::Demod) locked = loopLocks(q, r->digital);
                    if (getenv("PD_COUNT")) printf("    count %s %s\n", anaKindName(q.kind), locked ? "ok" : "no lock");
                    dropNoise(*r);
                    if (reports) points.swap(r->rdop.points);  // compared below
                    Visitor v;
                    v.write = &e;
                    v.locked = locked;
                    visit(v, *r);
                }
            },
            [&](Columns& got) -> std::string {
                if (!reports || got.size() < 2) return "";
                const std::string js(got.back().begin(), got.back().end()), text(got[got.size() - 2].begin(), got[got.size() - 2].end());
                got.resize(got.size() - 2);
                AnaRes r;
                r.req = q;
                Visitor v;
                v.read = &got;
                visit(v, r);
                const std::string cpp[] = {analysisReport(r), analysisReportJson(r)};
                if (q.kind == AnaKind::Spectrum || q.kind == AnaKind::RangeDoppler || !locked) {
                    dropNoise(r);
                    const auto& p = r.rdop.points;
                    const size_t lost = unmatched(points, p, r.rate) + unmatched(p, points, r.rate);
                    if (lost > 2 + points.size() / 25) {
                        std::string text = std::to_string(lost) + " points without a partner:";
                        for (const std::vector<RdPoint>* v : {&std::as_const(points), &p})
                            for (const RdPoint& o : *v) text += " " + number(o.delayS * r.rate) + "/" + number(o.dopplerHz) + "/" + number(o.db);
                        return text;
                    }
                    r.rdop.points.clear();
                    Expect e;
                    v = {};
                    v.write = &e;
                    v.locked = locked;
                    visit(v, r);
                    got = e.columns;
                }
                for (const auto& [a, b] : {std::pair(cpp[0], text), std::pair(cpp[1], js)}) {
                    if (a == cutLines(b)) continue;
                    const size_t i = (size_t)(std::mismatch(a.begin(), a.end(), b.begin(), b.end()).first - a.begin());
                    const size_t from = i > 60 ? i - 60 : 0;
                    return "the reports differ: C++ \"" + a.substr(from, 120) + "\", Rust \"" + b.substr(from, 120) + "\"";
                }
                return "";
            });
}

// Symbols with a carrier offset and some noise: 0 OOK, 1 FSK, 2 BPSK, 3 QPSK. The bits
// come in frames, now and then.
Input modem(int mode, int64_t n) {
    Input in;
    in.src.fs = pick({1e6, 2.4e6, 48e3});
    in.src.fc = pick({0.0, 100e6});
    in.src.fp.fmt = pick({SampleFormat::CF32, SampleFormat::CI16});
    const double sps = pick({(double)(4 + below(12)), uniform(4, 40)}), off = uniform(-0.05, 0.05), dev = uniform(0.02, 0.1), noise = logUniform(1e-3, 0.03);
    std::normal_distribution<float> g(0, (float)noise);
    const size_t frame = 40 + below(200);
    std::vector<int> head(frame / 2);
    for (int& b : head) b = (int)below(4);
    const bool frames = chance(50);
    std::vector<cf> x((size_t)n);
    double ph = 0;
    int64_t last = -1;
    int sym = 0;
    for (int64_t i = 0; i < n; ++i) {
        if (const auto k = (int64_t)((double)i / sps); k != last) {
            last = k;
            const size_t c = (size_t)k % frame;
            sym = frames && c < head.size() ? head[c] : (int)below(4);
        }
        ph += 2 * M_PI * (off + (mode == 1 ? (sym & 1 ? dev : -dev) : 0));
        const double a = mode == 0 ? 0.05 + 0.5 * (sym & 1) : 0.5, turn = mode == 2 ? M_PI * (sym & 1) : mode == 3 ? M_PI / 4 + M_PI / 2 * sym : 0;
        x[(size_t)i] = cf(std::polar(a, ph + turn)) + cf(g(rng), g(rng));
    }
    store(in, x);
    return in;
}
// Coherent pulses with two echoes; now and then with a stagger, a missing pulse or a jitter.
Input pulseTrain(int64_t n) {
    Input in;
    in.src.fs = pick({1e6, 10e6});
    in.src.fc = pick({0.0, 1e9});
    in.src.fp.fmt = pick({SampleFormat::CF32, SampleFormat::CI16});
    const double noise = logUniform(1e-4, 5e-3), pri = uniform(500, 3000), width = uniform(8, 0.1 * pri), chirp = chance(50) ? uniform(-0.3, 0.3) / width : 0;
    std::normal_distribution<float> g(0, (float)noise);
    std::vector<cf> x((size_t)n);
    for (cf& v : x) v = {g(rng), g(rng)};
    struct Echo {
        double delay, amp, f;
    };
    const Echo echoes[] = {{0, 0.5, 0}, {uniform(1.5 * width, 0.4 * pri), logUniform(0.005, 0.1), uniform(-0.4, 0.4) / pri},
                           {uniform(0.45, 0.8) * pri, logUniform(0.005, 0.1), uniform(-0.4, 0.4) / pri}};
    const int odd = (int)below(8);
    double t = uniform(10, pri);
    for (int k = 0; t < (double)n; ++k, t += pri * (odd == 0 && k % 2 ? 1.2 : 1)) {
        if (odd == 1 && k == 9) continue;
        const double jitter = odd == 2 ? uniform(-0.004, 0.004) * pri : 0;
        for (const Echo& e : echoes) {
            const double a = t + jitter + e.delay;
            for (auto i = (int64_t)std::ceil(a); (double)i < a + width && i < n; ++i) {
                const double u = (double)i - a;
                x[(size_t)i] += cf(std::polar(e.amp, 2 * M_PI * (e.f * (double)i + 0.05 * u + chirp * u * u / 2)));
            }
        }
    }
    store(in, x);
    return in;
}
// A carrier with a random walk of the phase, white phase noise, spurs and a drift.
Input carrier(int64_t n) {
    Input in;
    in.src.fs = 1e6;
    in.src.fc = pick({0.0, 100e6});
    in.src.fp.fmt = pick({SampleFormat::CF32, SampleFormat::CI16});
    const double walk = logUniform(1e-5, 1e-3), white = logUniform(1e-3, 0.05), off = uniform(-0.2, 0.2), drift = uniform(-1e-9, 1e-9);
    const double f1 = logUniform(1e-3, 0.3), a1 = logUniform(1e-3, 0.03);
    std::normal_distribution<double> g(0, 1);
    std::vector<cf> x((size_t)n);
    double w = 0;
    for (int64_t i = 0; i < n; ++i) {
        const auto t = (double)i;
        w += walk * g(rng);
        x[(size_t)i] = cf(std::polar(0.5, 2 * M_PI * (off * t + drift * t * t) + w + white * g(rng) + a1 * std::sin(2 * M_PI * f1 * t)));
    }
    store(in, x);
    return in;
}
Input analysisInput(AnaKind k) {
    const int64_t n = 20000 + (int64_t)below(200000);
    switch (k) {
    case AnaKind::Pulses:
    case AnaKind::Correlation:
    case AnaKind::RangeDoppler: return pulseTrain(n);
    case AnaKind::Constellation: return modem(3, n);
    case AnaKind::Symbols:
    case AnaKind::Cyclo: return modem((int)below(4), n);
    case AnaKind::PhaseNoise: return chance(90) ? carrier(n) : modem(3, n);
    default: return recording(n, (SampleFormat)below((size_t)SampleFormat::Count), logUniform(1e-3, 3e-2));
    }
}
void analyses() {
    AnaReq q;
    q.kind = (AnaKind)below((size_t)kAnaKinds);
    const int mode = (int)below(4);
    Input in = q.kind == AnaKind::Demod ? modem(mode, 20000 + (int64_t)below(200000)) : analysisInput(q.kind);
    q.reg.src = in.src;
    const int64_t n = in.src.file->numSamples(in.src.fp);
    q.reg.s0 = chance(50) ? 0 : (int64_t)below((size_t)n / 4);
    q.reg.s1 = chance(50) ? n : n - (int64_t)below((size_t)n / 4);
    if (chance(3)) q.reg.s1 = q.reg.s0 + (int64_t)below(600);
    if (chance(10)) q.reg.maxSamples = 10000 + (int64_t)below(50000);
    if (chance(25)) {
        q.reg.chanEnable = true;
        q.reg.chanOffset = uniform(-0.1, 0.1) * in.src.fs;
        q.reg.chanBw = uniform(0.3, 1) * in.src.fs;
    }
    std::string o;
    auto opt = [&](const std::string& key, const std::string& value, int percent = 30) {
        if (chance(percent)) o += (o.empty() ? "" : ",") + key + "=" + value;
    };
    const char* window = pick<const char*>({"rect", "hann", "hamming", "blackman", "bh", "flattop"});
    const double fs = in.src.fs, t0 = (double)q.reg.s0 / fs, t1 = (double)q.reg.s1 / fs, fc = in.src.fc;
    switch (q.kind) {
    case AnaKind::Measure:
    case AnaKind::Spectrum: {
        const double lo = fc + uniform(-0.6, 0.4) * fs;
        opt("nfft", number((double)(64 << below(9))), 70);
        opt("window", window);
        opt("overlap", number(uniform(0, 95)));
        opt("band", number(lo) + ":" + number(lo + uniform(0.001, 0.5) * fs), 50);
        opt("density", "1", 40);
        opt("density-step", number(uniform(0.2, 5)));
        break;
    }
    case AnaKind::Histogram: opt("bins", number(10 + (double)below(500)), 60); break;
    case AnaKind::Constellation:
        opt("carrier", pick<const char*>({"none", "mean", "power", "1.5k", "-20k"}), 60);
        opt("bins", number(10 + (double)below(500)));
        opt("power", pick<const char*>({"2", "4", "8"}), 20);
        q.cons.normalize = chance(70);
        if (chance(40)) q.cons.symbolRate = fs / uniform(4, 40), q.cons.symbolT0 = uniform(0, 1);
        break;
    case AnaKind::RangeDoppler:
        opt("reference", pick<const char*>({"mean", "pulse"}));
        opt("ref-pulse", number((double)below(30)), 20);
        opt("template", number(t0) + ":" + number(t0 + uniform(5, 100) / fs), 15);
        opt("pulses", number(4 + (double)below(100)));
        opt("pulse-db", number(uniform(3, 15)));
        opt("range-window", window);
        opt("doppler-window", window);
        opt("remove-zero", "1");
        opt("delays", number(uniform(0, 300) / fs) + ":" + number(uniform(301, 2500) / fs));
        opt("range-db", number(uniform(20, 80)));
        if (chance(10)) q.rdop.gaps = {n / 2};
        [[fallthrough]];
    case AnaKind::Pulses:
        // Far over the noise: a sample at the threshold can go either way.
        opt("threshold", number(uniform(14, 25)), 70);
        opt("hysteresis", number(uniform(0, 10)));
        opt("min-width", number(uniform(0, 30) / fs));
        opt("smooth", number(1 + (double)below(20)));
        if (chance(10)) q.pulse.maxPulses = 1 + (int)below(20);
        if (chance(30)) q.pulse.overlayPulses = (int)below(30);
        break;
    case AnaKind::Correlation:
        if (chance(30)) break;
        {
            const double a = uniform(t0, t1 - 300 / fs), b = a + uniform(1, 3000) / fs;
            opt("template", number(a) + ":" + number(b), 100);
            opt("search", number(t0) + ":" + number(t1), 90);
            opt("threshold", number(uniform(0.3, 0.9)), 80);
            if (chance(20)) q.corr.maxHits = 1 + (int)below(20);
        }
        break;
    case AnaKind::Symbols:
        opt("method", pick<const char*>({"envelope", "envchange", "frequency"}), 60);
        opt("trace", pick<const char*>({"i", "q", "am", "fm", "pm"}), 60);
        opt("rate", number(fs / uniform(4, 40)));
        opt("t0", number(uniform(0, 1)));
        opt("power", pick<const char*>({"2", "4", "8"}));
        if (chance(30)) q.sym.minRate = fs / uniform(50, 100), q.sym.maxRate = fs / uniform(3, 20);
        q.sym.eyeSymbols = (int)below(5);
        q.sym.eyeBins = 20 + (int)below(200);
        break;
    case AnaKind::Cyclo:
        opt("np", pick<const char*>({"16", "32", "64", "100"}));
        opt("blocks", pick<const char*>({"16", "64", "256", "2000"}));
        break;
    case AnaKind::Demod:
        opt("mode", pick<const char*>({"ook", "fsk", "bpsk", "qpsk"}), 5);
        if (o.empty()) opt("mode", std::vector<const char*>{"ook", "fsk", "bpsk", "qpsk"}[(size_t)mode], 100);
        opt("rate", number(fs / uniform(4, 40)), 10);
        opt("differential", "1");
        opt("loop", number(uniform(0, 0.1)));
        opt("table", "1");
        if (chance(10)) opt("threshold", number(uniform(0, 0.5)));
        if (chance(10)) q.digital.maxSymbols = 1 + (int)below(3000);
        break;
    case AnaKind::Detect:
        opt("nfft", number((double)(64 << below(6))), 70);
        opt("window", window);
        opt("threshold", number(uniform(14, 30)), 80);
        opt("resolution", number(uniform(0, 5000) / fs));
        opt("gap-time", number(uniform(0, 5000) / fs));
        opt("gap-freq", number(uniform(0, 0.02) * fs));
        opt("min-bw", number(uniform(0, 0.02) * fs));
        opt("min-duration", number(uniform(0, 5000) / fs));
        if (chance(10)) q.detect.maxSignals = 1 + (int)below(5);
        if (chance(20)) q.detect.maxRows = 16 + (int)below(200);
        break;
    case AnaKind::PhaseNoise:
        opt("per-decade", number(5 + (double)below(90)));
        opt("offsets", number(logUniform(1e-4, 1e-2) * fs) + ":" + number(logUniform(2e-2, 1) * fs));
        break;
    default: break;
    }
    const long before = different;
    analysisOf(in, q, o, true);
    if (different > before) printf("    kind %s\n", anaKindName(q.kind));
    in.src.file.reset();
    q.reg.src.file.reset();
    os::removeFile(in.path);
}

// The bit raster, the symbol cursors and the region of a detection.
void helpers() {
    std::vector<uint8_t> bits(below(chance(10) ? 1 : 6000));
    const size_t frame = 2 + below(300), fixed = below(frame);
    for (size_t i = 0; i < bits.size(); ++i) bits[i] = i >= frame && i % frame < fixed ? bits[i - frame] : (uint8_t)below(2);
    std::string text = pick<const char*>({"", "0x", " 0x", "0X"});
    for (size_t i = below(12); i > 0; --i) text += pick<const char*>({"0", "1", "1", "0", " ", "_", chance(20) ? "a" : "1", chance(5) ? "z" : "0"});
    const int lo = 2 + (int)below(20), hi = lo + (int)below(600), most = (int)below(10), width = (int)below(100);
    const auto offset = (int64_t)below(60) - 30;
    const size_t hits = below(100);
    const bool invert = chance(50), all = chance(50);
    const double rate = pick({0.0, logUniform(1, 1e6)}), t0 = chance(5) ? NAN : uniform(-1, 1), from = uniform(0, 3600), to = from + logUniform(1e-6, 1e-1);
    const double handle = uniform(from - 0.01, to + 0.01);
    Column args{(double)lo, (double)hi, (double)most, (double)width, (double)offset, (double)hits, (double)invert, (double)all, rate, t0, from, to, handle};
    append(args, column(bits));
    compare("raster " + text, {}, args, [&](Expect& e) {
        const auto per = bitPeriods(bits, lo, hi, most);
        Column len, score, a, b;
        for (const BitPeriod& p : per) len.push_back(p.len), score.push_back(p.score);
        e.add(len, kExact);
        e.add(score, within(1e-12));
        std::vector<uint8_t> pat;
        const bool ok = parseBitPattern(text, pat);
        if (!ok) pat.clear();
        e.add({(double)ok}, kExact);
        e.add(column(pat), kExact);
        const auto found = findBits(bits, pat, invert, hits);
        e.add(column(found), kExact);
        for (const BitRow& r : bitRows(bits.size(), width, offset, all ? nullptr : &found)) a.push_back((double)r.start), b.push_back((double)r.end);
        e.add(a, kExact);
        e.add(b, kExact);
        const SymbolCursors c = symbolCursors(rate, t0, from, to);
        e.add(c.xs, within(1e-12, 1e-14));
        e.add({c.s0, c.handle, (double)c.n, rateFromHandle(c.s0, handle, c.n)}, within(1e-12, 1e-6));
    });

    AnaRegion g;
    g.src.fs = logUniform(1e3, 1e8);
    g.src.fc = uniform(0, 1e9);
    g.chanEnable = chance(50);
    g.taps = g.chanEnable ? 101 : 0;
    DetectRes d;
    d.rowS = logUniform(1e-6, 1e-2), d.rbwHz = g.src.fs / 512;
    Detection u;
    u.t0 = uniform(0, 1), u.t1 = u.t0 + uniform(0, 1);
    u.fLo = g.src.fc + uniform(-0.5, 0.5) * g.src.fs, u.fHi = u.fLo + uniform(0, 0.9) * g.src.fs, u.fCenter = uniform(u.fLo, u.fHi);
    const auto kind = (AnaKind)below((size_t)kAnaKinds);
    const auto s0 = (int64_t)(uniform(0, 1) * g.src.fs), s1 = s0 + (int64_t)(uniform(0, 1.5) * g.src.fs);
    Input in;
    in.src = g.src;
    compare("detect_region", in, {(double)kind, d.rowS, d.rbwHz, u.t0, u.t1, u.fLo, u.fHi, u.fCenter, (double)s0, (double)s1, (double)g.chanEnable, 0, 1e3, (double)g.taps, 0},
            [&](Expect& e) {
                const AnaRegion r = detectRegion(g, d, u, kind, s0, s1);
                e.add({(double)r.s0, (double)r.s1, (double)r.taps}, kExact);
                e.add({r.chanOffset, r.chanBw}, within(0, 1e-12));
            });
}

// The options as text, some of them wrong: the error, or all the settings after them.
void options() {
    static const char* keys[] = {"nfft", "window", "overlap", "density", "density-step", "band", "max-samples", "bins", "carrier", "power", "threshold", "absolute",
        "hysteresis", "min-width", "smooth", "template", "reference", "ref-pulse", "pulses", "pulse-db", "range-window", "doppler-window", "remove-zero", "delays",
        "range-db", "search", "method", "rate", "t0", "trace", "np", "blocks", "per-decade", "offsets", "mode", "table", "differential", "loop", "resolution",
        "gap-time", "gap-freq", "min-bw", "min-duration", "colour", ""};
    std::string o;
    for (size_t k = 1 + below(3); k > 0; --k) {
        o += (o.empty() ? "" : ",") + std::string(keys[below(std::size(keys))]) + (chance(95) ? "=" : "");
        o += pick<const char*>({"0", "1", "2", "4", "-1", "100", "1k", "2.5M", "1e99", "nan", "inf", "", "bh", "hann", "mean", "power", "i", "fsk", "envelope", "template",
                                "0:1", "1:0", "-1:1", "1k:2k", "a:b", ":", "5 Hz", "0.3", "1e-3", "x\"y", "1,"});
    }
    Input in;
    in.src.fs = logUniform(1, 1e9);
    compare("options " + o, in, {}, [&](Expect& e) {
        AnaReq q;
        q.reg.src = in.src;
        if (!anaSetOptions(q, o, e.error)) return;
        const auto& [me, sp, hi, co, pu, cr, sy, cy, di, de, ph, rd] = std::tie(q.measure, q.spectrum, q.hist, q.cons, q.pulse, q.corr, q.sym, q.cyclo, q.digital, q.detect, q.phase, q.rdop);
        auto add = [&](std::initializer_list<double> v) { e.add(v, kExact); };
        add({(double)q.reg.maxSamples, (double)me.nfft, (double)me.window});
        add({(double)sp.nfft, (double)sp.window, sp.overlap, (double)sp.band, sp.fLo, sp.fHi, (double)sp.density, sp.densityStepDb});
        add({(double)hi.bins, (double)co.carrier, co.manualHz, (double)co.power, (double)co.normalize, (double)co.bins, (double)co.maxPoints, co.symbolRate, co.symbolT0});
        add({(double)pu.autoThreshold, pu.thresholdDb, pu.hysteresisDb, pu.minWidthS, (double)pu.smooth, (double)pu.maxPulses, (double)pu.overlayPulses});
        add({(double)cr.search, (double)cr.tmplS0, (double)cr.tmplS1, (double)cr.searchS0, (double)cr.searchS1, cr.threshold, (double)cr.maxHits});
        add({(double)sy.method, sy.minRate, sy.maxRate, sy.rate, (double)sy.haveT0, sy.t0, (double)sy.trace, (double)sy.eyeSymbols, (double)sy.eyeBins, (double)sy.power});
        add({(double)cy.np, (double)cy.maxP});
        add({(double)di.mode, di.rate, (double)di.autoThreshold, di.threshold, (double)di.differential, di.loopGain, (double)di.maxSymbols, (double)di.table});
        add({(double)de.nfft, (double)de.window, de.resolutionS, (double)de.autoThreshold, de.thresholdDb, de.gapS, de.gapHz, de.minBwHz, de.minDurS, (double)de.maxRows, (double)de.maxSignals});
        add({(double)ph.perDecade, ph.intLo, ph.intHi});
        add({(double)rd.reference, (double)rd.refPulse, (double)rd.tmplS0, (double)rd.tmplS1, (double)rd.pulses, rd.pulseDb, (double)rd.rangeWindow, (double)rd.dopplerWindow, (double)rd.removeZero, rd.delayLo, rd.delayHi, rd.rangeDb});
    });
}

// The demodulated audio, in blocks, while the settings change.
struct AudioStep {
    AudioParams p;
    double trim = 0;
    bool reset = false;
    int64_t n = 0;
};
long excused = 0, values = 0;
void audioOf(const Input& in, const std::vector<AudioStep>& steps, int64_t s0, bool bench = false) {
    Column args{(double)steps.size(), (double)s0};
    double gain = 1;
    for (const auto& s : steps) {
        const AudioParams& p = s.p;
        args.insert(args.end(), {(double)p.mode, p.offset, p.bw, (double)p.agc, p.gainDb, (double)p.deemph, p.bfo, (double)p.squelch, p.squelchDb, s.trim, (double)s.reset, (double)s.n});
        gain = std::max(gain, std::pow(10.0, p.gainDb / 20));
    }
    // Again with last-bit changes of the samples. At the start of a stream the signal is
    // almost 0, and samples in a row can be exactly opposite: rounding decides between a
    // step of +pi and -pi, and FM audio needs a while to get over the difference.
    const auto again = [&](Columns& got) -> std::string {
        std::vector<float> y[9];
        std::mt19937 bits(5);
        for (size_t k = 0; k < std::size(y); ++k) {
            AudioDemod d(in.src.fs);
            int64_t at = s0;
            for (const auto& s : steps) {
                std::vector<cf> x((size_t)s.n);
                in.src.file->read(in.src.fp, at, s.n, x.data());
                at += s.n;
                if (k)
                    for (cf& v : x) v = cf(v.real() * (1 + 1.2e-7f * (float)((int)(bits() % 3) - 1)), v.imag() * (1 + 1.2e-7f * (float)((int)(bits() % 3) - 1)));
                d.setParams(s.p);
                d.setRatioTrim(s.trim);
                if (s.reset) d.reset();
                d.process(x.data(), x.size(), y[k]);
            }
        }
        if (got.empty() || got[0].size() != y[0].size()) return {};
        double moved = 0;  // it decays slowly: the DC block and the de-emphasis
        for (size_t i = 0; i < y[0].size(); ++i) {
            moved *= 0.999;
            for (const auto& v : y) moved = std::max(moved, std::fabs((double)v[i] - y[0][i]));
            const double off = std::fabs(got[0][i] - y[0][i]);
            if (off > 2e-5 * gain && off < 30 * moved) got[0][i] = y[0][i], ++excused;
        }
        values += (long)y[0].size();
        return {};
    };
    compare("audio", in, args, [&](Expect& e) {
        AudioDemod d(in.src.fs);
        std::vector<float> y;
        Column power, rate, open, count;
        double secs = 0;
        int64_t at = s0;
        for (const auto& s : steps) {
            d.setParams(s.p);
            d.setRatioTrim(s.trim);
            if (s.reset) d.reset();
            std::vector<cf> x((size_t)s.n);
            in.src.file->read(in.src.fp, at, s.n, x.data());
            at += s.n;
            timed(e, [&] { return d.process(x.data(), x.size(), y), 0; });
            secs += e.secs;
            power.push_back(d.channelDb());
            rate.push_back(d.ifRate());
            open.push_back(d.squelchOpen());
            count.push_back((double)y.size());
        }
        e.secs = secs;
        e.add(column(y), within(2e-5 * gain, 1e-4, 1e-3));
        e.add(power, within(1e-3));
        e.add(rate, kExact);
        e.add(open, kExact);
        e.add(count, kExact);
    }, bench ? nullptr : std::function<std::string(Columns&)>(again));
}
void audios() {
    const Input& in = someRecording();
    const auto change = [&](AudioStep& s) {
        s.p.mode = (int)below((size_t)AudioMode::Count);
        s.p.bw = chance(50) ? audioModeDefaultBw((AudioMode)s.p.mode) : logUniform(100, 0.6 * in.src.fs);
        s.p.deemph = (int)below((size_t)Deemphasis::Count);
    };
    std::vector<AudioStep> steps(1 + below(6));
    for (size_t k = 0; k < steps.size(); ++k) {
        AudioStep& s = steps[k];
        if (k) s = steps[k - 1];
        if (!k || chance(15)) change(s);
        if (!k || chance(20)) s.p.offset = uniform(-0.5, 0.5) * in.src.fs;
        if (chance(20)) s.p.agc = !s.p.agc;
        if (chance(20)) s.p.gainDb = uniform(-30, 30);
        if (chance(20)) s.p.bfo = uniform(0, 3000);
        if (chance(25)) s.p.squelch = !s.p.squelch, s.p.squelchDb = uniform(-80, 0);
        if (chance(20)) s.trim = uniform(-0.005, 0.005);
        s.reset = chance(5);
        s.n = 1 + (int64_t)below(60000);
    }
    audioOf(in, steps, (int64_t)below(50000));
}

// --------------------------------------------------------------------------
// The times on a large recording: the best of 5 runs of each.
int bench(int64_t million, bool onlyAudio) {
    const int64_t n = million * 1'000'000;
    rng.seed(1);
    Input part = recording(1'000'000, SampleFormat::CI16, 0.02);
    part.src.fp = {};
    part.src.fp.fmt = SampleFormat::CI16;
    part.src.fs = 1e8;
    // The same million samples again and again: making more takes too long.
    Input in = part;
    in.path = os::joinPath(tmpDir, "large");
    {
        std::ofstream f(in.path, std::ios::binary);
        for (int64_t i = 0; i < million; ++i) f.write((const char*)part.src.file->data() + (part.src.file->sizeBytes() - 4'000'000), 4'000'000);
    }
    std::string err;
    in.src.file = IqFile::open(in.path, err);
    printf("%lld M samples of ci16, 100 MS/s. Milliseconds, the best of 5\n%-34s %9s %9s %7s\n", (long long)million, "", "C++", "Rust", "ratio");
    bool slower = false;
    auto row = [&](const char* what, const std::function<void()>& f) {
        if (onlyAudio && std::string(what).rfind("audio", 0) != 0) return;
        double c = INFINITY, r = INFINITY;
        for (int i = 0; i < 5; ++i) {
            cppTime = rustTime = 0;
            f();
            c = std::min(c, cppTime);
            r = std::min(r, rustTime);
        }
        slower |= r > 1.05 * c;
        printf("%-34s %9.1f %9.1f %7.2f\n", what, c * 1e3, r * 1e3, r / c);
        fflush(stdout);
    };
    WaterfallReq w;
    w.src = in.src;
    w.s1 = n;
    for (const int nfft : {256, 1024, 8192, 65536}) {
        w.nfft = nfft;
        row(("waterfall, N " + std::to_string(nfft)).c_str(), [&] { waterfallOf(in, w); });
    }
    DemodReq d;
    d.src = in.src;
    d.s1 = std::min<int64_t>(n, 4'000'000);
    row("demod, 4 M samples", [&] { demodOf(in, d); });
    d.chanEnable = true;
    d.chanBw = 1e6;
    d.chanOffset = 7e6;
    d.s1 = std::min<int64_t>(n, 30'000'000);
    row("demod, 30 M samples, 1 MHz channel", [&] { demodOf(in, d); });
    d.chanBw = 20e6;
    d.s1 = n;
    row("demod, all, 20 MHz channel", [&] { demodOf(in, d); });
    row("channel, 1 M outputs, 1 thread", [&] { channelOf(in, d, 0, 1'000'000, false); });
    OverviewReq o;
    o.src = in.src;
    row("overview", [&] { overviewOf(in, o); });
    // On 8 M samples: a carrier, a burst in each million, and a wide one.
    std::vector<SuppressBox> boxes{{0, 0.08, 1e6, 1.2e6, nullptr}, {0.04, 0.0401, -5e7, 5e7, nullptr}};
    for (int i = 0; i < 8; ++i) boxes.push_back({0.01 * i + 0.002, 0.01 * i + 0.006, -2e7, -1.5e7, nullptr});
    for (int m = 0; m < 3; ++m) {
        SuppressParams p;
        p.method = m;
        p.interpolate = m == 2;
        row((std::string("suppress, 8 M, ") + suppressMethodName((SuppressMethod)m)).c_str(), [&] { suppressOf(in, p, boxes, 0, 8'000'000); });
    }
    SuppressScanReq s;
    s.src = in.src;
    s.s1 = std::min<int64_t>(n, 16'000'000);
    s.detect.thresholdDb = 20;
    row("suppression scan and render, 16 M", [&] { scanOf(in, s, {}); });
    // The analysis: 8 M samples of a signal for each kind (the same samples for some of them).
    const Input train = pulseTrain(8'000'000), symbols = modem(3, 8'000'000), tone = carrier(8'000'000);
    for (int k = 0; k < kAnaKinds; ++k) {
        AnaReq q;
        q.kind = (AnaKind)k;
        const bool pulses = q.kind == AnaKind::Pulses || q.kind == AnaKind::RangeDoppler, modulated = q.kind == AnaKind::Demod || q.kind == AnaKind::Symbols || q.kind == AnaKind::Cyclo || q.kind == AnaKind::Constellation;
        const Input& x = pulses ? train : modulated ? symbols : q.kind == AnaKind::PhaseNoise ? tone : in;
        q.reg.src = x.src;
        q.reg.s1 = &x == &in ? std::min<int64_t>(n, 32'000'000) : 8'000'000;
        if (&x == &in) q.reg.maxSamples = 8'000'000;
        row((std::string("analysis, ") + anaKindName(q.kind)).c_str(), [&] { analysisOf(x, q, q.kind == AnaKind::Demod ? "mode=qpsk" : "", false); });
    }
    AnaReq search;
    search.kind = AnaKind::Correlation;
    search.reg.src = in.src;
    row("analysis, template search, 32 M", [&] { analysisOf(in, search, "template=10u:30u,search=0:0.32", false); });
    // The audio of a radio's stream: 5 s at 10 MS/s in blocks of 10 ms.
    Input radio = in;
    radio.src.fs = 10e6;
    for (int m = 0; m < (int)AudioMode::Count; ++m) {
        AudioStep a;
        a.p.mode = m;
        a.p.bw = audioModeDefaultBw((AudioMode)m);
        a.p.offset = 1.1e6;
        a.n = 100'000;
        row((std::string("audio, 5 s at 10 MS/s, ") + audioModeName((AudioMode)m)).c_str(), [&] { audioOf(radio, std::vector<AudioStep>(500, a), 0, true); });
    }
    // The same at 1 MS/s, where the channel filter takes most of the time.
    radio.src.fs = 1e6;
    for (const auto& [m, bw] : {std::pair{AudioMode::WFM, 200e3}, {AudioMode::NFM, 12.5e3}, {AudioMode::AM, 500e3}, {AudioMode::NFM, 60e3}}) {
        AudioStep a;
        a.p.mode = (int)m;
        a.p.bw = bw;
        a.p.offset = 1.1e5;
        a.n = 10'000;
        row((std::string("audio, 8 s at 1 MS/s, ") + audioModeName(m) + " " + std::to_string((int)(bw / 1e3)) + " kHz").c_str(), [&] { audioOf(radio, std::vector<AudioStep>(800, a), 0, true); });
    }
    if (slower) printf("Rust is slower in at least one row (more than 5 %%)\n");
    return different ? 1 : 0;
}
}  // namespace

int main(int argc, char** argv) {
    const std::vector<std::pair<std::string, void (*)()>> groups{{"filter", filters}, {"peak", peaks}, {"segment", segments},
        {"waterfall", waterfalls}, {"demod", demods}, {"channel", channels}, {"groups", groupings}, {"live", lives},
        {"suppress", suppressions}, {"scan", scans}, {"settings", settings}, {"extract", extracts}, {"name", names},
        {"analysis", analyses}, {"option", options}, {"raster", helpers}, {"audio", audios}};
    std::vector<std::string> only;
    uint64_t seed = 1;
    int64_t million = 0;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        if (a == "--seconds" && i + 1 < argc) seconds = atof(argv[++i]);
        else if (a == "--seed" && i + 1 < argc) seed = strtoull(argv[++i], nullptr, 10);
        else if (a == "--bench" && i + 1 < argc) million = atoll(argv[++i]);
        else only.push_back(a);
    }
    tmpDir = os::makeTempDir("wvt_parity_dsp_");
    if (tmpDir.empty()) {
        printf("cannot make a temporary folder\n");
        return 2;
    }
    int failed = 0;
    if (million > 0) failed = bench(million, only == std::vector<std::string>{"audio"});
    else
        for (const auto& [name, run] : groups) {
            if (!only.empty() && std::find(only.begin(), only.end(), name) == only.end()) continue;
            rng.seed(seed);
            group = name;
            compared = different = 0;
            cppTime = rustTime = 0;
            const auto end = Clock::now() + std::chrono::duration<double>(seconds);
            while (Clock::now() < end) run();
            failed += different > 0;
            printf("  [%s] %s: %ld comparisons, %ld different; %.0f ms in C++, %.0f ms in Rust\n", different ? "FAIL" : " ok ", name.c_str(),
                   compared, different, cppTime * 1e3, rustTime * 1e3);
            if (excused) printf("         %ld of %ld audio values differ, where C++ itself moves after a last-bit change\n", excused, values);
            excused = 0;
            fflush(stdout);
        }
    os::removeTree(tmpDir);
    return failed ? 1 : 0;
}
