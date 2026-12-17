// Live signal detection self-test (issue #121): the detector on made-up
// waterfall rows, the trigger, the --signal-opt parser, and a recording that
// starts before its trigger. Also the persistence spectrum (issue #148): its
// counts, and those of a live engine with the simulated receiver. Exit status is nonzero on failure.
#include <chrono>
#include <cmath>
#include <cstdio>
#include <functional>
#include <random>
#include <string>
#include <thread>
#include <vector>

#include "common/os.h"
#include "device/live.h"
#include "dsp/density.h"
#include "dsp/live_detect.h"
#include "io/iq_file.h"
#include "io/recorder.h"

namespace {
int failures = 0;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}
std::string fmt(const char* f, double a, double b = 0) {
    char s[200];
    snprintf(s, sizeof s, f, a, b);
    return s;
}

// A stream of rows: 1024 columns of 1 kHz around 100 MHz, 30 rows/s, noise of
// mean 1e-8 (-80 dB) averaged over `ffts` FFTs.
constexpr int kCols = 1024;
constexpr double kRate = 1.024e6, kFc = 100e6, kRowSamples = kRate / 32;
struct Stream {
    LiveDetector det;
    std::mt19937 rng{3};
    int ffts = 8;
    int64_t row = 0;
    double noise = 1e-8;
    // Adds n rows; put(row, cells) adds the signals.
    void run(int n, const std::function<void(int64_t, std::vector<float>&)>& put) {
        std::gamma_distribution<float> g((float)ffts, 1.f / (float)ffts);
        std::vector<float> c(kCols);
        for (int i = 0; i < n; ++i, ++row) {
            for (float& v : c) v = (float)noise * g(rng);
            put(row, c);
            det.add(c.data(), kCols, kFc - kRate / 2, kFc + kRate / 2, (int64_t)((double)row * kRowSamples),
                    (int64_t)((double)(row + 1) * kRowSamples), ffts);
        }
    }
    void update(const LiveDetectParams& p = {}, double lo = 0, double hi = 1e12) { det.update(p, kRate, lo, hi, 600); }
};
void put(std::vector<float>& c, int a, int b, float v) {
    for (int k = a; k < b; ++k) c[(size_t)k] += v;
}
void nothing(int64_t, std::vector<float>&) {}

const LiveSignal* at(const LiveDetector& d, int col) {
    const double f = kFc - kRate / 2 + (col + 0.5) * kRate / kCols;
    for (const LiveSignal& s : d.signals())
        if (f >= s.fLo && f <= s.fHi) return &s;
    return nullptr;
}

void testDetector() {
    printf("detector\n");
    {
        Stream s;
        s.run(LiveDetector::kMinRows - 1, [](int64_t, auto& c) { put(c, 100, 110, 1e-4f); });
        s.update();
        check(s.det.signals().empty(), "too few rows: nothing yet");
    }
    for (int f : {1, 2, 4, 32}) {
        Stream s;
        s.ffts = f;
        size_t n = 0;
        for (int k = 0; k < 40; ++k) {
            s.run(50, nothing);
            s.update();
            for (const LiveSignal& x : s.det.signals()) n += x.active;
        }
        check(n == 0, fmt("noise only, rows of %.0f FFTs: %.0f false signals in 2000 rows", f, (double)n));
    }
    Stream s;
    // A carrier from the start, a burst in rows 100 to 130, a carrier from row 200.
    auto sig = [](int64_t r, std::vector<float>& c) {
        put(c, 100, 104, 1e-4f);
        if (r >= 100 && r < 130) put(c, 500, 520, 1e-5f);
        if (r >= 200) put(c, 800, 803, 1e-6f);
    };
    s.run(110, sig);
    s.update();
    const LiveSignal* b = at(s.det, 510);
    check(b && b->active && b->startKnown && b->r0 == 100, "a burst that is on, with its start");
    check(b && std::fabs(b->fLo - (kFc - kRate / 2 + 500e3)) < 1 && std::fabs(b->bw() - 20e3) < 1, "its band: 20 columns");
    check(b && b->s0 == (int64_t)(100 * kRowSamples), "its start in samples");
    const LiveSignal* c0 = at(s.det, 101);
    check(c0 && c0->active && !c0->startKnown, "a carrier that was on at the start: its start is not known");
    s.run(40, sig);
    s.update();
    b = at(s.det, 510);
    check(b && !b->active && b->r0 == 100 && b->r1 == 130, "the burst ended: rows 100 to 130");
    // Past the rows that the detector holds (256): the starts stay.
    for (int k = 0; k < 14; ++k) {
        s.run(50, sig);
        s.update();
    }
    const LiveSignal* c2 = at(s.det, 801);
    check(s.row == 850 && c2 && c2->active && c2->startKnown && c2->r0 == 200, "a long carrier keeps its start, row 200");
    c0 = at(s.det, 101);
    check(c0 && c0->active && !c0->startKnown && c0->r0 == 0, "the first carrier: still one signal, start not known");
    check(at(s.det, 510) == nullptr, "the burst left the history (600 rows)");
    check(s.det.signals().size() == 2, fmt("2 signals in all: %.0f", (double)s.det.signals().size()));
    {
        // The burst stays in the list, unchanged, after it left the rows held.
        Stream t;
        t.run(150, sig);
        for (int k = 0; k < 30; ++k) {
            t.update();
            t.run(10, sig);
        }
        t.update();
        b = at(t.det, 510);
        check(b && !b->active && b->r0 == 100 && b->r1 == 130, "a burst that the detector no longer holds stays in the list");
    }
    {
        // Filters: the band, the bandwidth, the duration.
        Stream t;
        t.run(140, sig);
        t.update({}, kFc - kRate / 2 + 480e3, kFc - kRate / 2 + 540e3);
        check(t.det.signals().size() == 1 && at(t.det, 510), "in a band: the burst only");
        LiveDetectParams p;
        p.minBwHz = 10e3;
        t.update(p);
        check(t.det.signals().size() == 1 && at(t.det, 510), "a minimum bandwidth: the burst only");
        p.minBwHz = 0;
        p.minDurS = 2;
        t.update(p);
        check(t.det.signals().size() == 1 && at(t.det, 101), "a minimum duration: the carrier only");
        p = {};
        p.thresholdDb = 35;
        t.update(p);
        check(t.det.signals().size() == 1 && at(t.det, 101), "a threshold over the burst: the carrier only");
    }
    {
        // Time for an update with the most cells (the window does about 5 in a second).
        Stream t;
        t.run(300, sig);
        const auto t0 = std::chrono::steady_clock::now();
        for (int k = 0; k < 20; ++k) t.update();
        const double ms = std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count() * 1e3 / 20;
        printf("  an update takes %.1f ms\n", ms);
    }
}

void testTrigger() {
    printf("trigger\n");
    using Act = SignalTrigger::Act;
    const double rate = 1000;  // 1 sample = 1 ms
    const SignalTriggerParams p;
    auto sig = [](int64_t s0, int64_t s1, bool active, bool known = true) {
        LiveSignal s;
        s.s0 = s0;
        s.s1 = s1;
        s.active = active;
        s.startKnown = known;
        return s;
    };
    SignalTrigger t;
    check(t.poll({sig(10, 20, true)}, 20, rate, p, false) == Act::None, "not armed: nothing");
    t.arm(1000);
    check(t.poll({sig(500, 1200, true)}, 1200, rate, p, false) == Act::None, "a signal that was on when armed: nothing");
    check(t.poll({sig(1100, 1300, true, false)}, 1300, rate, p, false) == Act::None, "a signal with no known start: nothing");
    check(t.poll({sig(500, 2100, true), sig(2000, 2100, true)}, 2100, rate, p, false) == Act::Start && t.startAt() == 1750,
          "a new signal at 2000: start at 1750 (0.25 s before)");
    check(t.recording() && t.poll({sig(500, 2500, true), sig(2000, 2200, false)}, 3200, rate, p, true) == Act::None,
          "1 s after it: still recording (the old carrier does not count)");
    check(t.poll({sig(2000, 2200, false), sig(3100, 3250, false)}, 3300, rate, p, true) == Act::None, "a second signal: goes on");
    check(t.poll({sig(2000, 2200, false), sig(3100, 3250, false)}, 4251, rate, p, true) == Act::Stop, "1 s after the second: stop");
    check(t.armed() && t.poll({sig(2000, 2200, false), sig(3100, 3250, false)}, 4300, rate, p, false) == Act::None,
          "the same signals do not start another one");
    check(t.poll({sig(3400, 4400, true)}, 4400, rate, p, false) == Act::Start,
          "a signal from before the stop that was found late: start");
    check(t.poll({sig(3400, 9000, true)}, 9000, rate, p, false) == Act::None && !t.recording(), "the recording hit its limit");
    check(t.poll({sig(3400, 9500, true)}, 9500, rate, p, false) == Act::None, "... the signal that is still on does not start one");
    check(t.poll({sig(9600, 9700, true)}, 9700, rate, p, true) == Act::None, "another recording runs: wait");
    check(t.poll({sig(9600, 9800, true)}, 9800, rate, p, false) == Act::None, "... and a signal from then does not count");
    check(t.poll({sig(9900, 9950, false)}, 10000, rate, p, false) == Act::Start, "a short burst that ended already: start");
    t.arm(0);
    check(t.poll({sig(100, 200, true)}, 200, rate, p, false) == Act::Start && t.startAt() == 0, "never from before the stream");
}

void testOptions() {
    printf("options\n");
    LiveDetectParams d;
    SignalTriggerParams t;
    int n = 0;
    std::string err;
    check(liveSignalOptions("threshold=12,min-bw=5k,min-duration=20m,gap=0.1,before=0.5,after=2,count=3", d, t, n, err) &&
              d.thresholdDb == 12 && d.minBwHz == 5000 && std::fabs(d.minDurS - 0.02) < 1e-12 && d.gapS == 0.1 && t.beforeS == 0.5 &&
              t.afterS == 2 && n == 3,
          "all the keys " + err);
    check(liveSignalOptions("", d, t, n, err), "empty: no change");
    for (const char* bad : {"threshold", "threshold=x", "foo=1", "threshold=1", "after=-1", "count=1.5", "count=-1"})
        check(!liveSignalOptions(bad, d, t, n, err) && !err.empty(), std::string("refused: ") + bad + " (" + err + ")");
}

// A ring with a ramp of samples: the recording starts at the position that was asked for.
void testRecorder(const std::string& dir) {
    printf("a recording from before now\n");
    auto ring = std::make_shared<SampleRing>(1 << 16, 4);  // ci16
    auto push = [&](int64_t from, int64_t n) {
        std::vector<int16_t> v((size_t)n * 2);
        for (int64_t i = 0; i < n; ++i) {
            v[(size_t)i * 2] = (int16_t)((from + i) & 0x7fff);
            v[(size_t)i * 2 + 1] = 0;
        }
        ring->push((const uint8_t*)v.data(), n);
    };
    push(0, 50000);
    RecordSource src;
    src.fmt = SampleFormat::CI16;
    src.rate = 10000;
    src.fc = 1e6;
    auto record = [&](int64_t startAt, const char* name, int64_t more) -> std::vector<std::complex<float>> {
        Recorder rec;
        RecordConfig c;
        c.exactPath = dir + "/" + name;
        c.startTime = 0;
        src.startAt = startAt;
        std::string err;
        if (!rec.start(ring, src, c, err)) {
            check(false, "start: " + err);
            return {};
        }
        push(ring->written(), more);
        rec.stop();
        const auto st = rec.status();
        auto f = IqFile::open(st.dataPath, err);
        FormatParams fp;
        fp.fmt = SampleFormat::CI16;
        if (!f || st.failed) {
            check(false, "read back: " + err + st.stopReason);
            return {};
        }
        std::vector<std::complex<float>> x((size_t)f->numSamples(fp));
        f->read(fp, 0, (int64_t)x.size(), x.data());
        return x;
    };
    auto first = [](const std::vector<std::complex<float>>& x) { return x.empty() ? -1.0 : std::round((double)x[0].real() * 32768); };
    auto a = record(40000, "before", 100);
    check(a.size() == 10100 && first(a) == (40000 & 0x7fff), fmt("from 40000 at 50000: %.0f samples (10100), the first is %.0f", (double)a.size(), first(a)));
    auto b = record(-1, "now", 50);
    check(b.size() == 50 && first(b) == (50100 & 0x7fff), fmt("from now: %.0f samples (50), the first is %.0f", (double)b.size(), first(b)));
    auto c = record(0, "old", 0);
    check((int64_t)c.size() == ring->capacity() / 2, fmt("from a position that is too old: half the ring, %.0f", (double)c.size()));
    auto d = record(1'000'000, "future", 10);
    check(d.size() == 10, "from a position that is not there yet: now");
    // A start that fails leaves the ring open for the producer.
    Recorder rec;
    RecordConfig rc;
    rc.exactPath = dir + "/before";
    std::string err;
    check(!rec.start(ring, src, rc, err), "a name that exists is refused");
    const int64_t w = ring->written();
    for (int i = 0; i < 10; ++i) push(ring->written(), 20000);
    check(ring->written() == w + 200000 && ring->droppedGate() == 0, "... and the ring does not wait for it");
}
// The fraction of column c at db or higher (and the sum of the column).
double above(const DensityImage& d, int c, double db) {
    double s = 0;
    for (int k = 0; k < d.levels; ++k)
        if (d.db0 + k * d.step >= db - 1e-9) s += d.frac[(size_t)k * (size_t)d.cols + (size_t)c];
    return s;
}
double worstSum(const DensityImage& d) {
    double e = 0;
    for (int c = 0; c < d.cols; ++c) e = std::max(e, std::fabs(above(d, c, -1e9) - 1));
    return e;
}

void testDensity() {
    printf("persistence spectrum\n");
    double err = 0;
    for (int i = 0; i < 16000; ++i) {
        const double db = -200 + i * 0.0137;
        err = std::max(err, std::fabs(fastDb((float)std::pow(10, db / 10)) - db));
    }
    check(err < 0.04, fmt("fastDb is within %.3f dB (0.04)", err));
    DensityGrid g;
    g.reset(4, 0.5);
    DensityImage d;
    g.image(0, 4, d);
    check(d.levels == 0, "no FFTs: empty");
    // Column 1: -20 dB in 10 % of the FFTs, else -60 dB. Column 2: zero power. Column 3: over the top.
    for (int i = 0; i < 1000; ++i) {
        const float p[4] = {1.05e-5f, i % 10 ? 1.05e-6f : 1.05e-2f, 0.f, 1e6f};  // not on the edge of a cell
        g.add(p, 4, 1);
    }
    g.image(100, 500, d);
    check(worstSum(d) < 1e-5, fmt("each column adds up to 1 (error %.1g)", worstSum(d)));
    check(std::fabs(above(d, 1, -21) - 0.1) < 1e-5, fmt("a level that is on 10 %% of the time: %.4f", above(d, 1, -21)));
    check(std::fabs(d.at(250, -59.9) - 0.9) < 1e-5 && std::fabs(d.at(250, -19.9) - 0.1) < 1e-5, "at(): the cell at a frequency and a level");
    check(std::isnan(d.at(99, -60)) && std::isnan(d.at(500, -60)) && std::isnan(d.at(250, 50)), "at(): nothing outside");
    check(d.peak == 1 && d.ffts == 1000, "the largest fraction and the number of FFTs");
    // Pooling: the largest bin of each column counts.
    g.reset(2, 1);
    const float q[8] = {1e-8f, 1e-8f, 1.05e-3f, 1e-8f, 1.05e-5f, 1e-8f, 1e-8f, 1e-8f};
    g.add(q, 8, 1);
    g.image(0, 2, d);
    check(d.at(0.5, -29.9) == 1 && d.at(1.5, -49.9) == 1, "more bins than columns: the largest one");
    // Decay: 100 old FFTs, kept by a half 3 times, then 100 new ones at a different level.
    g.reset(1, 0.5);
    const float a = 1.05e-3f, b = 1.05e-6f;
    for (int i = 0; i < 100; ++i) g.add(&a, 1, 1);
    for (int i = 0; i < 3; ++i) g.decay(0.5);
    for (int i = 0; i < 100; ++i) g.add(&b, 1, 1);
    g.image(0, 1, d);
    check(std::fabs(above(d, 0, -31) - 12.5 / 112.5) < 1e-5 && worstSum(d) < 1e-5, fmt("a decay: the old part is %.4f (0.1111)", above(d, 0, -31)));
    for (int i = 0; i < 40; ++i) g.decay(0.4);  // the weight goes over its limit on the way
    g.add(&b, 1, 1);
    g.image(0, 1, d);
    check(above(d, 0, -31) == 0 && std::fabs(above(d, 0, -61) - 1) < 1e-5 && d.levels <= 20, "after a long decay the old level is gone");
}

// The simulator: a carrier at -250 kHz that is always on, and FSK bursts of
// 60 ms every 250 ms at +650 kHz (24 %).
void testLiveDensity() {
    printf("the persistence spectrum of a live engine\n");
    for (int avg : {0, 1}) {
        LiveEngine live([] {});
        StreamConfig sc;
        sc.driver = "sim";
        sc.fc = 100e6;
        sc.rate = 2e6;
        LiveParams p;
        p.nfft = 256;
        p.avg = avg;
        p.density = true;
        p.densityDecayS = 0;
        live.setParams(p);
        std::string err;
        if (!live.start(sc, err)) {
            check(false, "start: " + err);
            return;
        }
        DensityImage d;
        LiveRows r;
        const auto t0 = std::chrono::steady_clock::now();
        // Whole periods of the burst, about 2 s. A slow computer gets more time.
        while (d.ffts * 256 < 4e6 && std::chrono::steady_clock::now() - t0 < std::chrono::seconds(30)) {
            std::this_thread::sleep_for(std::chrono::milliseconds(20));
            live.takeRows(r);
            live.takeDensity(d);
        }
        const std::string how = avg ? "1 FFT in a row: " : "automatic average: ";
        if (d.cols != 256) {
            check(false, how + "no density");
            return;
        }
        auto col = [&](double f) { return (int)((f - d.f0) / (d.f1 - d.f0) * d.cols); };
        check(worstSum(d) < 1e-3, how + fmt("each column adds up to 1 (error %.1g, %.0f FFTs)", worstSum(d), d.ffts));
        const int cw = col(99.75e6);
        check(above(d, cw, -40) > 0.99, how + fmt("the carrier is on in %.3f of the FFTs", above(d, cw, -40)));
        double on = 0;
        for (int c = col(100.62e6); c <= col(100.68e6); ++c) on = std::max(on, above(d, c, -70));
        check(on > 0.15 && on < 0.35, how + fmt("the bursts are on in %.3f (0.24)", on));
        p.nfft = 512;  // another size: the old density does not come back
        live.setParams(p);
        DensityImage e;
        for (int i = 0; i < 500 && e.cols != 512; ++i) {
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
            live.takeDensity(e);
        }
        check(e.cols == 512 && e.ffts < d.ffts, how + "a new FFT size starts again");
        live.stop();
    }
}
}  // namespace

int main() {
    const std::string dir = os::makeTempDir("wvt_live_");
    if (dir.empty()) {
        perror("makeTempDir");
        return 1;
    }
    testDetector();
    testTrigger();
    testOptions();
    testRecorder(dir);
    testDensity();
    testLiveDensity();
    os::removeTree(dir);
    printf("%s\n", failures ? "FAILED" : "all passed");
    return failures ? 1 : 0;
}
