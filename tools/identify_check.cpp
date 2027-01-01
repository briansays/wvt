// Identification self-test: made-up signals of each form, with random symbol
// rates, carrier offsets and noise, at different SNRs. It counts how often the
// best guess is the right form, and checks that noise and short regions give
// no sure answer. Then the table of known signals.
//   identify_check             the checks
//   identify_check --table [N] the results of N signals of each form and SNR
// Exit status is nonzero on failure.
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <complex>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <map>
#include <random>
#include <string>
#include <thread>
#include <vector>

#include "common/os.h"
#include "dsp/identify.h"
#include "dsp/identify_scan.h"

namespace {
using cd = std::complex<double>;
using cvec = std::vector<cf>;
thread_local std::mt19937 rng(1);
int failures = 0;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}
// Not the distributions of <random>: they give other numbers with each standard library.
double uni(double a, double b) { return a + (b - a) * ((double)rng() + 0.5) / 4294967296.0; }
double gauss() {
    const double r = std::sqrt(-2 * std::log(uni(0, 1)));
    return r * std::cos(uni(0, 2 * M_PI));
}

// Symbols at `sps` samples (also when that is not whole), with root raised cosine pulses. alpha < 0: with sharp edges.
double rrc(double t, double a) {
    if (std::abs(t) < 1e-9) return 1 + a * (4 / M_PI - 1);
    if (std::abs(std::abs(4 * a * t) - 1) < 1e-9)
        return a / M_SQRT2 * ((1 + 2 / M_PI) * std::sin(M_PI / (4 * a)) + (1 - 2 / M_PI) * std::cos(M_PI / (4 * a)));
    return (std::sin(M_PI * t * (1 - a)) + 4 * a * t * std::cos(M_PI * t * (1 + a))) / (M_PI * t * (1 - 16 * a * a * t * t));
}
cvec linear(int64_t n, double sps, double alpha, const std::function<cd(int64_t)>& sym) {
    std::vector<cd> s;
    for (int64_t k = 0; k < (int64_t)((double)n / sps) + 18; ++k) s.push_back(sym(k));
    cvec x((size_t)n);
    for (int64_t i = 0; i < n; ++i) {
        if (alpha < 0) {
            x[(size_t)i] = cf(s[(size_t)((double)i / sps)]);
            continue;
        }
        const double t = (double)i / sps + 8;
        const auto c = (int64_t)std::floor(t);
        cd v = 0;
        for (int64_t k = std::max<int64_t>(0, c - 7); k <= c + 8 && k < (int64_t)s.size(); ++k) v += s[(size_t)k] * rrc(t - (double)k, alpha);
        x[(size_t)i] = cf(v);
    }
    return x;
}
// FM with the deviation dev(k) in cycles per sample.
cvec fmOf(const std::vector<double>& dev) {
    cvec x(dev.size());
    double ph = uni(0, 1);
    for (size_t i = 0; i < dev.size(); ++i) {
        ph += dev[i];
        ph -= std::floor(ph);
        x[i] = cf(std::polar(1.0, 2 * M_PI * ph));
    }
    return x;
}
// Gaussian-filtered levels: bt 0 = sharp steps.
cvec fsk(int64_t n, double sps, double h, int levels, double bt) {
    std::vector<double> d((size_t)n);
    std::vector<int> s((size_t)((double)n / sps) + 2);
    for (int& v : s) v = 2 * (int)(rng() % (unsigned)levels) - (levels - 1);
    for (int64_t i = 0; i < n; ++i) d[(size_t)i] = 0.5 * h / sps * s[(size_t)((double)i / sps)];
    if (bt > 0) {
        const double sg = std::sqrt(std::log(2)) / (2 * M_PI * bt) * sps;
        const int r = (int)std::ceil(3 * sg);
        std::vector<double> g;
        double sum = 0;
        for (int k = -r; k <= r; ++k) g.push_back(std::exp(-0.5 * k * k / (sg * sg))), sum += g.back();
        std::vector<double> o(d.size(), 0.0);
        for (int64_t i = 0; i < n; ++i)
            for (int k = -r; k <= r; ++k) o[(size_t)i] += g[(size_t)(k + r)] / sum * d[(size_t)std::clamp<int64_t>(i + k, 0, n - 1)];
        d.swap(o);
    }
    return fmOf(d);
}
// Like speech: noise from 300 Hz to 3 kHz with syllables. rate: samples per second.
std::vector<double> speech(int64_t n, double rate) {
    std::vector<double> v((size_t)n, 0.0);
    struct Tone { double f, a, ph; };
    std::vector<Tone> t;
    const double pitch = uni(90, 200);
    for (int h = 3; h * pitch < 3000; ++h) t.push_back({h * pitch, std::exp(-h * pitch / 900) * uni(0.3, 1), uni(0, 6.28)});
    double rms = 0;
    const double syl = uni(3, 5), p0 = uni(0, 6);
    for (int64_t i = 0; i < n; ++i) {
        const double s = (double)i / rate, vib = 0.03 * std::sin(2 * M_PI * 2.7 * s) / 2.7;
        for (const Tone& q : t) v[(size_t)i] += q.a * std::sin(2 * M_PI * q.f * (s + vib) + q.ph);
        v[(size_t)i] *= std::pow(0.5 + 0.5 * std::sin(2 * M_PI * syl * s + p0), 1.5) + 0.05;
        rms += v[(size_t)i] * v[(size_t)i];
    }
    rms = std::sqrt(rms / (double)n);
    for (double& x : v) x /= rms;
    return v;
}
cvec hilbert(const std::vector<double>& v) {  // the upper sideband
    const int N = nextPow2((int64_t)v.size());
    cvec X((size_t)N);
    for (size_t i = 0; i < v.size(); ++i) X[i] = cf((float)v[i], 0);
    getFFT(N)->forward(X.data());
    for (int k = N / 2; k < N; ++k) X[(size_t)k] = 0;
    for (cf& c : X) c = std::conj(c) / (float)N;
    getFFT(N)->forward(X.data());
    for (cf& c : X) c = std::conj(c);
    X.resize(v.size());
    return X;
}

struct Made {
    cvec x;
    double rate = 0;  // the symbol rate, cycles per sample (0 = none)
    double bw = 0;    // about, cycles per sample: for the noise
    double fs = 1e6;
};
constexpr int64_t kN = 1 << 17;

const std::vector<std::pair<IdentForm, std::function<Made()>>>& makers() {
    using F = IdentForm;
    auto sps = [] { return uni(6, 24); };
    static const std::vector<std::pair<F, std::function<Made()>>> m = {
        {F::Carrier, [] { return Made{cvec((size_t)kN, cf(1, 0)), 0, 0.002}; }},
        {F::AM, [] {  // voice at 48 kHz, 30 to 90 % peaks
             auto v = speech(kN, 48000);
             const double d = uni(0.12, 0.3);
             Made r{cvec((size_t)kN), 0, 0.125, 48e3};
             for (size_t i = 0; i < v.size(); ++i) r.x[i] = cf((float)std::max(0.0, 1 + d * v[i]), 0);
             return r;
         }},
        {F::FM, [] {  // narrow-band voice at 96 kHz
             auto v = speech(kN, 96000);
             const double d = uni(1000, 2000) / 96000;
             for (double& q : v) q *= d;
             return Made{fmOf(v), 0, 0.13, 96e3};
         }},
        {F::OOK, [sps] {
             const double t = sps();
             Made r{cvec((size_t)kN), 1 / t, 2 / t};
             std::vector<int> b;
             for (int64_t k = 0; k < kN; ++k) {
                 while (b.size() <= (size_t)((double)k / t)) b.push_back((int)(rng() & 1));
                 r.x[(size_t)k] = (float)b.back();
             }
             return r;
         }},
        {F::FSK2, [sps] {
             const double t = sps(), h = uni(0.5, 2), bt = rng() & 1 ? 0.5 : 0;
             return Made{fsk(kN, t, h, 2, bt), 1 / t, (1 + h) / t};
         }},
        {F::FSK4, [sps] {
             const double t = sps(), h = uni(0.27, 0.6);
             return Made{fsk(kN, t, h, 4, rng() & 1 ? 0.7 : 0), 1 / t, (1 + 3 * h) / t};
         }},
        {F::BPSK, [sps] {
             const double t = sps(), a = rng() % 4 ? uni(0.2, 0.5) : -1;
             return Made{linear(kN, t, a, [](int64_t) { return cd(rng() & 1 ? 1 : -1); }), 1 / t, 1.2 / t};
         }},
        {F::QPSK, [sps] {
             const double t = sps(), a = rng() % 4 ? uni(0.2, 0.5) : -1;
             const bool quarter = rng() & 1;
             double ph = 0;
             return Made{linear(kN, t, a, [&](int64_t) { return std::polar(1.0, ph += M_PI / 2 * (double)(rng() & 3) + (quarter ? M_PI / 4 : 0)); }),
                         1 / t, 1.2 / t};
         }},
        {F::PSK8, [sps] {
             const double t = sps(), a = uni(0.25, 0.6);
             return Made{linear(kN, t, a, [](int64_t) { return std::polar(1.0, M_PI / 4 * (double)(rng() & 7)); }), 1 / t, 1.2 / t};
         }},
        {F::QAM, [sps] {
             const double t = sps(), a = uni(0.2, 0.5);
             const int M = rng() & 1 ? 4 : 8;
             auto lv = [M] { return 2.0 * (double)(rng() % (unsigned)M) - (M - 1); };
             return Made{linear(kN, t, a, [&](int64_t) { return cd(lv(), lv()); }), 1 / t, 1.2 / t};
         }},
        {F::OFDM, [] {
             const int N = 256, used = 180, cp = rng() & 1 ? 18 : 64;
             const double a = 1;
             Made r{{}, 0, (double)used / N / 2};
             auto fft = getFFT(2 * N);  // half of the rate is used
             while ((int64_t)r.x.size() < kN) {
                 cvec X((size_t)(2 * N), cf(0, 0));
                 for (int k = -used / 2; k <= used / 2; ++k)
                     if (k) X[(size_t)((k + 2 * N) % (2 * N))] = cf((float)((rng() & 1 ? 1 : -1) * a), (float)((rng() & 1 ? 1 : -1) * a));
                 fft->forward(X.data());
                 r.x.insert(r.x.end(), X.end() - 2 * cp, X.end());
                 r.x.insert(r.x.end(), X.begin(), X.end());
             }
             r.x.resize((size_t)kN);
             return r;
         }},
        {F::SSB, [] { return Made{hilbert(speech(kN, 24000)), 0, 0.11, 24e3}; }},
        {F::Chirp, [] {
             const double bw = uni(0.05, 0.3), T = uni(300, 3000);
             const bool tri = rng() & 1;
             std::vector<double> d((size_t)kN);
             for (int64_t k = 0; k < kN; ++k) {
                 double u = std::fmod((double)k / T, tri ? 2.0 : 1.0);
                 if (u > 1) u = 2 - u;
                 d[(size_t)k] = bw * (u - 0.5);
             }
             return Made{fmOf(d), 0, bw};
         }},
        {F::Pulsed, [] {
             const double w = uni(20, 200), pri = w * uni(5, 30), bw = rng() & 1 ? uni(8, 20) / w : 0;
             Made r{cvec((size_t)kN, cf(0, 0)), 0, std::max(bw, 2 / w)};
             for (int64_t k = 0; k < kN; ++k) {
                 const double t = std::fmod((double)k, pri) - w / 2 - 20;
                 if (std::abs(t) < w / 2) r.x[(size_t)k] = cf(std::polar(1.0, M_PI * bw / w * t * t));
             }
             return r;
         }},
    };
    return m;
}

// The signal (its mean power while it is on) with a carrier offset and noise: snr in its bandwidth.
cvec withNoise(const Made& m, double snrDb, double offset) {
    double p = 0;
    int64_t on = 0;
    for (const cf& v : m.x) p += std::norm(v), on += std::norm(v) > 1e-6;
    p /= (double)std::max<int64_t>(1, on);
    const double s = std::sqrt(p / std::pow(10, snrDb / 10) / m.bw / 2), ph = uni(0, 6);
    cvec y(m.x.size());
    for (size_t k = 0; k < y.size(); ++k)
        y[k] = cf(cd(m.x[k]) * std::polar(1.0, 2 * M_PI * offset * (double)k + ph) + cd(s * gauss(), s * gauss()));
    return y;
}
IdentRes identify(const cvec& y, double rate, double center, bool haveCenter = true) {
    IdentRes r;
    IdentInput in;
    in.rate = rate;
    in.center = center;
    in.haveCenter = haveCenter;
    std::string err;
    identifySignal(y, in, r, err, [] { return false; });
    if (!err.empty()) r.notes.push_back(err);
    return r;
}
std::string values(const IdentRes& r) {
    std::string s;
    char b[80];
    for (const auto& [k, v] : identValues(r.feat)) {
        snprintf(b, sizeof b, " %s=%.4g", k, v);
        s += b;
    }
    return s;
}
// The identification of all the signals in a file (identify_scan.h).
void checkScan() {
    printf("all the signals in a recording\n");
    auto det = [](double t0, double t1, double fc, double bw, double power) {
        Detection d;
        d.t0 = t0, d.t1 = t1, d.fCenter = fc, d.fLo = fc - bw / 2, d.fHi = fc + bw / 2, d.powerDb = power;
        return d;
    };
    const auto g = identGroup({det(0, 1, 1e6, 1e4, -20), det(0.5, 1.5, 1e6, 1e4, -20), det(2, 3, 1.001e6, 1.2e4, -22),
                               det(2, 3, 1.1e6, 1e4, -20), det(4, 5, 1e6, 1e4, -35), det(4, 5, 1e6, 8e4, -20)}, 1000);
    check(g.size() == 5, "bursts of one signal go together; not those at the same time, or with another band or power (" + std::to_string(g.size()) + " of 5)");

    constexpr double fs = 1e6, fc = 50e6;  // nothing in the table at 50 MHz has these forms and rates
    constexpr int64_t n = 600000;
    rng.seed(7);
    const auto qpsk = linear(n, 20, 0.35, [](int64_t) { return std::polar(1.0, M_PI / 2 * (double)(rng() % 4)); });
    const auto data = fsk(n, 100, 2, 2, 0);
    cvec x((size_t)n);
    for (int64_t i = 0; i < n; ++i) {
        const double t = (double)i / fs;
        cd v = 0.2 * cd(qpsk[(size_t)i]) * std::polar(1.0, 2 * M_PI * 200e3 * t) + 0.05 * std::polar(1.0, 2 * M_PI * 20e3 * t);
        if (std::fmod(t, 0.15) < 0.05) v += 0.2 * cd(data[(size_t)i]) * std::polar(1.0, -2 * M_PI * 200e3 * t);
        x[(size_t)i] = cf(v + cd(0.004 * gauss(), 0.004 * gauss()));
    }
    const std::string dir = os::makeTempDir("wvt_identify_"), path = dir + "/all.cf32";
    FILE* f = fopen(path.c_str(), "wb");
    check(f && fwrite(x.data(), sizeof(cf), x.size(), f) == x.size(), "write the recording");
    if (f) fclose(f);
    {
        IdentScanReq q;
        std::string err;
        q.src.file = IqFile::open(path, err);
        q.src.fp.fmt = SampleFormat::CF32;
        q.src.fs = fs;
        q.src.fc = fc;
        q.s1 = q.hi = n;
        auto text = [](const IdentScanRes& r) {
            std::string s;
            for (const IdentScanSignal& u : r.sig) s += (s.empty() ? "" : " | ") + identLabel(u);
            return s;
        };
        auto at = [&](const IdentScanRes& r, double off, IdentForm form, size_t times) {
            return std::any_of(r.sig.begin(), r.sig.end(), [&](const IdentScanSignal& u) {
                return std::abs(u.strongest().fCenter - fc - off) < 15e3 && !u.ident.forms.empty() && u.ident.forms[0].form == form &&
                       u.ident.forms[0].level == IdentLevel::High && u.on.size() == times;
            });
        };
        const auto r = identifyScan(q, [] { return false; });
        check(r && r->err.empty() && r->sig.size() == 3 && at(*r, 200e3, IdentForm::QPSK, 1) && at(*r, -200e3, IdentForm::FSK2, 4) &&
                  at(*r, 20e3, IdentForm::Carrier, 1),
              "QPSK, 4 bursts of 2-FSK and a carrier: " + text(*r));
        q.bandLo = fc + 100e3, q.bandHi = fc + 300e3;
        const auto band = identifyScan(q, [] { return false; });
        check(band && band->sig.size() == 1 && at(*band, 200e3, IdentForm::QPSK, 1), "only the band in view: " + text(*band));
        q.bandLo = q.bandHi = 0;
        q.maxSignals = 1;
        const auto one = identifyScan(q, [] { return false; });
        check(one && one->sig.size() == 1 && one->more, "at most maxSignals, and it says that there are more");
        check(!identifyScan(q, [] { return true; }), "cancelled: no result");
    }
    if (!os::removeTree(dir)) printf("could not remove %s\n", dir.c_str());

    {  // The Cancel button: the running job stops, gives no result, and the same request runs again.
        std::atomic<int> started{0};
        std::atomic<bool> quick{false};
        Worker<int, int> w([&](const int& v, const CancelFn& cancelled, Progress*) -> std::shared_ptr<int> {
            ++started;
            while (!quick)
                if (cancelled()) return nullptr;
                else std::this_thread::sleep_for(std::chrono::milliseconds(1));
            return std::make_shared<int>(v);
        }, nullptr);
        auto wait = [](const std::function<bool()>& done) {
            for (int k = 0; k < 5000; ++k) {
                if (done()) return true;  // once: take() gives a result one time
                std::this_thread::sleep_for(std::chrono::milliseconds(1));
            }
            return false;
        };
        w.submit(1);
        wait([&] { return started == 1; });
        w.cancel();
        const bool stopped = wait([&] { return !w.busy(); });
        check(stopped && !w.take(), "a cancelled job stops without a result");
        quick = true;
        w.submit(1);
        std::shared_ptr<int> r;
        check(wait([&] { return (r = w.take()) != nullptr; }) && *r == 1, "and the same request can run again");
    }

    // A test tone: its frequency is at its two ends most of the time, as 2-FSK is.
    std::vector<double> tone((size_t)kN);
    for (size_t i = 0; i < tone.size(); ++i) tone[i] = 0.01 * std::sin(2 * M_PI * 0.005 * (double)i);
    const IdentRes t = identify(withNoise({fmOf(tone), 0, 0.03}, 30, 0), 1e5, 50e6);
    check(!t.forms.empty() && t.forms[0].form == IdentForm::FM, "FM with a test tone is not 2-FSK: " + (t.forms.empty() ? "unknown" : t.forms[0].text));
}
}  // namespace

int main(int argc, char** argv) {
    const bool table = argc > 1 && !strcmp(argv[1], "--table");
    const int count = table ? (argc > 2 ? std::atoi(argv[2]) : 20) : 12;
    const char* only = table && argc > 3 ? argv[3] : nullptr;
    printf("the form of %d signals of each kind and SNR\n", count);
    std::atomic<int> sureWrong{0}, sure{0}, next{0};
    constexpr double kSnrs[] = {30, 20, 14, 8};
    struct Row { std::string text; bool ok = true, judged = false; };
    std::vector<Row> rows(makers().size() * 4);
    // Each form and SNR has its own random numbers, so the order of the threads does not matter.
    auto work = [&] {
        for (int job; (job = next++) < (int)rows.size();) {
            const auto& [form, make] = makers()[(size_t)job / 4];
            const double snr = kSnrs[job % 4];
            if (only && std::string(only) != identFormKey(form)) continue;
            rng.seed(1000u + (unsigned)job);
            int right = 0, rateOk = 0;
            std::map<std::string, int> got;
            std::string bad;
            for (int i = 0; i < count; ++i) {
                const Made m = make();
                const IdentRes r = identify(withNoise(m, snr, uni(-0.12, 0.12)), m.fs, 100e6);
                const bool ok = !r.forms.empty() && r.forms[0].form == form;
                right += ok;
                rateOk += ok && (m.rate == 0 || std::abs(r.feat.rate / m.fs / m.rate - 1) < 0.01);
                if (!r.forms.empty() && r.forms[0].level == IdentLevel::High) ++sure, sureWrong += !ok;
                ++got[r.forms.empty() ? "unknown" : std::string(identFormKey(r.forms[0].form)) + "/" + identLevelName(r.forms[0].level)];
                if (only && !ok) bad += "\n   " + values(r);
            }
            std::string s;
            for (const auto& [k, v] : got) s += " " + k + ":" + std::to_string(v);
            char b[400];
            snprintf(b, sizeof b, "%-8s %2.0f dB: %3.0f %% right, rate %3.0f %% |%s", identFormKey(form), snr, 100. * right / count, 100. * rateOk / count, s.c_str());
            Row& w = rows[(size_t)job];
            w.text = b + bad;
            // 4-FSK needs more SNR for its levels, and pulses for their edges (the SNR is that of the peak, in the band of the pulse).
            w.judged = !table && snr >= (form == IdentForm::FSK4 || form == IdentForm::Pulsed ? 20 : 14);
            w.ok = right >= count - (form == IdentForm::SSB ? 3 : 2) && rateOk >= right - 1;
        }
    };
    std::vector<std::thread> pool;
    for (unsigned i = 0; i < std::clamp(std::thread::hardware_concurrency(), 1u, 8u); ++i) pool.emplace_back(work);
    for (std::thread& t : pool) t.join();
    for (const Row& w : rows) {
        if (w.judged) check(w.ok, w.text);
        else if (!w.text.empty()) printf("         %s\n", w.text.c_str());
    }
    printf("high confidence: %d, wrong: %d\n", sure.load(), sureWrong.load());
    if (only) return 0;
    check(sureWrong * 50 <= sure, "at most 2 % of the sure answers are wrong");

    printf("no signal\n");
    int high = 0;
    for (int i = 0; i < 10; ++i) {
        const IdentRes r = identify(withNoise(Made{cvec(1 << 16, cf(1, 0)), 0, 1}, -60, 0), 1e6, 100e6);
        if (!r.forms.empty()) high += r.forms[0].level != IdentLevel::Low;
    }
    check(high == 0, "noise alone: no medium or high answer (" + std::to_string(high) + " of 10)");
    check(identify(cvec(100, cf(1, 0)), 1e6, 0).forms.empty(), "a short region: no answer");
    check(identify(cvec(100000, cf(0, 0)), 1e6, 0).forms.empty(), "zeros: no answer");

    printf("known signals\n");
    auto known = [&](const char* what, const cvec& x, double rate, double center, const char* name, bool have = true) {
        const IdentRes r = identify(x, rate, center, have);
        std::string s;
        for (const IdentMatch& m : r.matches) s += std::string(s.empty() ? "" : " | ") + m.name + " (" + identLevelName(m.level) + ")";
        check(!r.matches.empty() && r.matches[0].name.rfind(name, 0) == 0, std::string(what) + ": " + (s.empty() ? "nothing" : s));
        return r;
    };
    const Made ais{fsk(kN, 10, 0.5, 2, 0.4), 0.1, 0.15};
    const IdentRes a = known("GMSK, 9600 Bd at 161.975 MHz", withNoise(ais, 20, 0), 96e3, 161.975e6, "AIS");
    check(!a.matches.empty() && a.matches[0].level == IdentLevel::High, "AIS is a sure answer: the frequency, the form and the rate fit");
    const IdentRes n = identify(withNoise(ais, 20, 0), 96e3, 50e6);
    for (const IdentMatch& m : n.matches) check(m.name.rfind("AIS", 0) != 0, "at 50 MHz it is not AIS");
    known("GMSK, 270.833 kBd at 940 MHz", withNoise({fsk(kN, 8, 0.5, 2, 0.3), 0.125, 0.17}, 20, 0), 270833.3 * 8, 940e6, "GSM");
    known("4-FSK, 4800 Bd at 460 MHz", withNoise({fsk(kN, 10, 0.27, 4, 0.7), 0.1, 0.2}, 20, 0), 48e3, 460e6, "DMR");
    {
        auto v = speech(kN, 96000);
        for (double& q : v) q *= 1500. / 96000;
        known("FM voice at 156.8 MHz", withNoise({fmOf(v), 0, 0.13}, 25, 0), 96e3, 156.8e6, "Marine");
        auto w = speech(kN, 48000);
        cvec x((size_t)kN);
        for (size_t i = 0; i < x.size(); ++i) x[i] = cf((float)std::max(0.0, 1 + 0.25 * w[i]), 0);
        known("AM voice at 121.5 MHz", withNoise({x, 0, 0.125}, 25, 0), 48e3, 121.5e6, "Aircraft voice");
        const IdentRes r = identify(withNoise({x, 0, 0.125}, 25, 0), 48e3, 0, false);
        check(r.matches.empty(), "without a center frequency, AM has no match");
    }
    checkScan();
    printf(failures ? "%d FAILED\n" : "all passed\n", failures);
    return failures ? 1 : 0;
}
