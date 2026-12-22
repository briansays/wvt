// Compares the C++ signal generator with its Rust port on random waveforms:
// the samples and the times of the pulses while the parameters change, loaded
// recordings, previews, files, descriptions and the transmit limits. Texts,
// times and counts must be the same, samples within single-precision rounding.
//
//   parity_siggen [--seconds S] [--seed N] [GROUP...]
//   parity_siggen --bench            the times of both
//
// Exit status is nonzero when anything differs.
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <functional>
#include <iterator>
#include <random>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include "common/os.h"
#include "device/sdr_device.h"
#include "siggen/siggen.h"
#include "siggen/siggen_out.h"
#include "wire_siggen.h"
#include "wvt_rust.h"

std::unique_ptr<SdrDevice> openSimDevice(const StreamConfig& cfg, std::string&);  // src/device/sdr_sim.cpp

namespace {
using Clock = std::chrono::steady_clock;
using Column = std::vector<double>;
using rust::Op;

std::mt19937_64 rng;
size_t below(size_t n) { return n ? (size_t)(rng() % n) : 0; }
bool chance(int percent) { return (int)below(100) < percent; }
double uniform(double a, double b) { return std::uniform_real_distribution<double>(a, b)(rng); }
double logUniform(double a, double b) { return std::exp(uniform(std::log(a), std::log(b))); }
template <class T>
T pick(std::initializer_list<T> v) { return v.begin()[below(v.size())]; }

std::string tmpDir, group;
double seconds = 1.5;
long compared = 0, different = 0, filled = 0;
double cppTime = 0, rustTime = 0;

double secondsSince(Clock::time_point t) { return std::chrono::duration<double>(Clock::now() - t).count(); }

struct Result {
    std::vector<Column> columns;
    std::vector<std::string> texts;
    double secs = 0;
};
// `abs[c]`: how much a value of column c may differ (0 for the rest). With a
// linewidth or a chirp, both sides round a phase of many turns to a float: a last
// bit of it moves a sample here and there by more.
std::string difference(const Result& a, const Result& b, const std::vector<double>& abs) {
    char s[200];
    if (a.texts != b.texts) {
        for (size_t i = 0; i < std::min(a.texts.size(), b.texts.size()); ++i)
            if (a.texts[i] != b.texts[i]) return "C++  \"" + a.texts[i].substr(0, 700) + "\"\n    Rust \"" + b.texts[i].substr(0, 700) + "\"";
        return "the number of texts";
    }
    if (a.columns.size() != b.columns.size()) return "the number of columns";
    for (size_t c = 0; c < a.columns.size(); ++c) {
        const Column &x = a.columns[c], &y = b.columns[c];
        if (x.size() != y.size()) {
            snprintf(s, sizeof s, "column %zu has %zu values, Rust has %zu", c, x.size(), y.size());
            return s;
        }
        size_t few = x.size() / 500;
        for (size_t i = 0; i < x.size(); ++i) {
            if (x[i] == y[i] || (std::isnan(x[i]) && std::isnan(y[i]))) continue;
            if (c < abs.size() && std::fabs(x[i] - y[i]) <= abs[c]) continue;
            if (few && c < abs.size() && abs[c] > 0 && std::fabs(x[i] - y[i]) <= 200 * abs[c] && few--) continue;
            snprintf(s, sizeof s, "column %zu, value %zu of %zu: C++ %.12g, Rust %.12g", c, i, x.size(), x[i], y[i]);
            return s;
        }
    }
    return {};
}
// A message shows bytes that are not UTF-8 as U+FFFD in Rust.
std::string message(const std::string& s) { return rust::get<std::string>(Op::MessageText, s); }
template <class... A>
Result fromRust(Op op, const A&... args) {
    wire::Enc q;
    q.all(args...);
    Result r;
    std::string answer;
    if (!rust::callRaw(op, q.b, answer)) {
        r.texts = {"error: " + answer};
        return r;
    }
    wire::Dec(answer).all(r.columns, r.texts, r.secs);
    return r;
}
void judge(const std::string& what, const Result& cpp, const Result& rust, const std::vector<double>& abs = {}) {
    ++compared;
    filled += !cpp.columns.empty() && !cpp.columns[0].empty();
    cppTime += cpp.secs;
    rustTime += rust.secs;
    const std::string d = difference(cpp, rust, abs);
    if (d.empty() || ++different > 5) return;
    printf("  [FAIL] %s: %s\n    %s\n", group.c_str(), what.c_str(), d.c_str());
}

// --------------------------------------------------------------------------
// Recordings to play: a few files that stay for the whole run.
struct Recording {
    std::string path;
    FormatParams fp;
    double rate, secs;
};
std::vector<Recording> recordings;

Recording store(const std::string& name, const std::vector<std::complex<float>>& x, FormatParams fp, double rate) {
    std::string raw((size_t)fp.headerBytes, 'h');
    const size_t at = raw.size();
    raw.resize(at + x.size() * (size_t)formatBytesPerSample(fp.fmt));
    encodeSamples(fp.fmt, x.data(), (int64_t)x.size(), (uint8_t*)raw.data() + at);
    const std::string path = os::joinPath(tmpDir, name);
    std::ofstream(path, std::ios::binary).write(raw.data(), (std::streamsize)raw.size());
    return {path, fp, rate, (double)x.size() / rate};
}
std::vector<std::complex<float>> someSamples(size_t n) {
    std::vector<std::complex<float>> x(n);
    std::normal_distribution<float> g(0, 0.02f);
    const double f = uniform(-0.4, 0.4), a = logUniform(0.01, 0.6);
    for (size_t i = 0; i < n; ++i) x[i] = std::complex<float>(std::polar(a, 2 * M_PI * f * (double)i)) + std::complex<float>(g(rng), g(rng));
    return x;
}
void makeRecordings() {
    for (int k = 0; k < 6; ++k) {
        FormatParams fp;
        fp.fmt = (SampleFormat)k;
        fp.headerBytes = k == 2 ? 64 : 0;
        fp.swapIQ = k == 3;
        recordings.push_back(store("play" + std::to_string(k), someSamples(200 + below(9000)), fp, pick({1e6, 2e6, 2.4e6, 48e3})));
    }
    recordings.push_back(store("silent", std::vector<std::complex<float>>(500), {}, 1e6));
}

// A waveform; most of them are valid.
WaveformParams waveform(int mode = -1) {
    WaveformParams p;
    p.mode = (GenMode)(mode < 0 ? (int)below(4) : mode);
    p.rate = pick({1e6, 2e6, 2.4e6, 1e7 / 3});
    p.fc = pick({0.0, 100e6, 915e6});
    p.offset = chance(20) ? 0 : uniform(-0.45, 0.45) * p.rate;
    p.ampDb = chance(30) ? -6 : uniform(-60, 0);
    if (chance(30)) p.phaseDeg = uniform(-400, 400);
    if (chance(30)) p.driftHzPerSec = uniform(-1e6, 1e6);
    p.pri = chance(40) ? pick({1e-3, 1.0 / 3000, 200.5e-6, 100e-6}) : logUniform(40e-6, 3e-3);
    p.pw = p.pri * uniform(0.02, 0.7);
    if (chance(50)) {
        p.edge = (EdgeShape)below(4);
        p.rise = p.pw * uniform(0, 0.5);
        p.fall = p.pw * uniform(0, 0.5);
    }
    p.priPattern = (PriPattern)below(3);
    p.stagger.clear();
    for (size_t n = 1 + below(4); n > 0; --n) p.stagger.push_back(p.pri * uniform(1, 2));
    p.jitterPct = uniform(0, 25);
    p.seed = (uint32_t)rng();
    if (chance(30)) {
        p.burstPulses = 1 + (int)below(5);
        p.burstGap = uniform(0, 3e-3);
    }
    if (chance(40)) p.startDelay = uniform(0, 2e-3);
    p.intra = (IntraMod)below(5);
    p.chirpBw = uniform(0.01, 0.9) * p.rate;
    p.barkerLen = pick({2, 3, 4, 5, 7, 11, 13});
    if (chance(40)) {
        p.fSweep = (SweepShape)below(5);
        p.fFrom = uniform(-0.45, 0.45) * p.rate;
        p.fTo = uniform(-0.45, 0.45) * p.rate;
        p.sweepPeriod = logUniform(20e-6, 20e-3);
        p.fStep = std::fabs(p.fTo - p.fFrom) / uniform(1, 9);
        p.fDwell = logUniform(5e-6, 2e-3);
    }
    if (chance(25)) {
        p.aSweep = (SweepShape)below(4);
        p.aFrom = uniform(-80, 0);
        p.aTo = uniform(-80, 0);
        if (p.fSweep == SweepShape::Off) p.sweepPeriod = logUniform(20e-6, 20e-3);
    }
    auto play = [&](std::string& path, FormatParams& fp, double& rate, double& start, double& len) {
        const Recording& r = recordings[below(recordings.size() - (chance(97) ? 1 : 0))];
        path = chance(98) ? r.path : tmpDir + "/none";
        fp = r.fp;
        rate = chance(20) ? 0 : r.rate;
        if (p.rate / r.rate > 5) rate = p.rate;  // (not many times longer)
        if (chance(30)) start = uniform(0, 1.05) * r.secs;
        if (chance(30)) len = uniform(0.01, 1.2) * r.secs;
    };
    play(p.playPath, p.playFp, p.playRate, p.playStart, p.playLen);
    p.playLoop = chance(75);
    if (chance(50)) p.playGap = uniform(0, 1e-3);
    for (size_t n = 1 + below(4); n > 0; --n) {
        ChainItem c;
        play(c.path, c.fp, c.fileRate, c.start, c.len);
        c.offset = chance(40) ? 0 : uniform(-0.45, 0.45) * p.rate;
        c.keepLevel = chance(50);
        c.ampDb = uniform(-50, 0);
        c.repeats = 1 + (int)below(3);
        if (chance(50)) c.gapAfter = uniform(0, 1e-3);
        p.chain.push_back(c);
    }
    p.chainLoops = (int)below(4);
    if (chance(25)) {
        p.noise = true;
        p.snrDb = uniform(0, 60);
    }
    if (chance(15)) {
        p.dcI = uniform(-0.2, 0.2);
        p.dcQ = uniform(-0.2, 0.2);
    }
    if (chance(15)) {
        p.iqGainDb = uniform(-3, 3);
        p.iqPhaseDeg = uniform(-10, 10);
    }
    if (chance(15)) p.linewidth = logUniform(0.1, 1e4);
    return p;
}
// Another setting or two, as in the window; sometimes another waveform.
WaveformParams edited(WaveformParams p) {
    const WaveformParams q = waveform((int)p.mode);
    switch (below(14)) {
        case 0: p.ampDb = q.ampDb; break;
        case 1: p.offset = q.offset; break;
        case 2: p.pri = q.pri, p.pw = q.pw, p.rise = p.fall = 0; break;
        case 3: p.priPattern = q.priPattern, p.stagger = q.stagger; break;
        case 4: p.seed = q.seed, p.phaseDeg = q.phaseDeg; break;
        case 5: p.burstPulses = q.burstPulses, p.burstGap = q.burstGap; break;
        case 6: p.chainLoops = q.chainLoops; break;
        case 7: std::shuffle(p.chain.begin(), p.chain.end(), rng); break;
        case 8: p.chain[0].ampDb = q.chain[0].ampDb, p.chain[0].keepLevel = false, p.chain[0].repeats = q.chain[0].repeats; break;
        case 9: p.playGap = q.playGap, p.playLoop = q.playLoop; break;
        case 10: p.fSweep = q.fSweep, p.fFrom = q.fFrom, p.fTo = q.fTo, p.fStep = q.fStep, p.fDwell = q.fDwell, p.sweepPeriod = q.sweepPeriod; break;
        case 11: p.intra = q.intra; break;
        case 12: p.startDelay = q.startDelay, p.noise = q.noise; break;
        default: {
            const double rate = p.rate, fc = p.fc;
            p = waveform();
            p.rate = rate, p.fc = fc;
        }
    }
    return p;
}

Column part(const std::vector<std::complex<float>>& x, bool imag) {
    Column c(x.size());
    for (size_t i = 0; i < x.size(); ++i) c[i] = imag ? x[i].imag() : x[i].real();
    return c;
}
void add(Column& c, const std::vector<SigGen::Pulse>& pulses) {
    for (const auto& p : pulses) c.insert(c.end(), {(double)p.start, (double)p.len, (double)p.item, (double)p.rep});
}

struct Step {
    WaveformParams p;
    int64_t n;
};
}  // namespace
namespace wire {
template <class A>
void fields(A& a, Step& s) { a.all(s.p, s.n); }
}  // namespace wire
namespace {
void runOf(const std::vector<Step>& steps, double tune) {
    Result e;
    int64_t total = 0;
    for (const Step& s : steps) total += s.n;
    std::vector<std::complex<float>> x((size_t)total);
    Column events, state;
    SigGen g(steps[0].p, tune);
    const auto t = Clock::now();
    int64_t at = 0;
    for (const Step& s : steps) {
        g.setParams(s.p);
        g.generate(x.data() + at, s.n);
        at += s.n;
        add(events, g.lastPulses());
        state.insert(state.end(), {(double)g.chainPasses(), (double)g.endSample(), (double)g.finished()});
    }
    e.secs = secondsSince(t);
    e.columns = {part(x, false), part(x, true), events, state};
    e.texts = {g.error()};
    double level = 1e-3;
    for (const auto& v : x) level = std::max(level, (double)std::abs(v));
    std::string what;
    for (const Step& s : steps) what += (what.empty() ? "" : " | ") + std::to_string(s.n) + ": " + describeParams(s.p);
    judge(what, e, fromRust(Op::SiggenRun, steps, tune), {2e-6 * level, 2e-6 * level});
}
void runs() {
    std::vector<Step> steps{{waveform(), 1 + (int64_t)below(30000)}};
    if (!checkParams(steps[0].p).ok()) return;
    while (chance(65) && steps.size() < 12) {
        Step s{edited(steps.back().p), 1 + (int64_t)below(8000)};
        if (!checkParams(s.p).ok()) continue;
        // C++ goes on with the old pulse or item when the recording that follows it cannot be loaded; Rust is silent.
        std::string err;
        if (steps.back().p.mode != GenMode::Playback && s.p.mode == GenMode::Playback && !loadPlayback(s.p, err)) continue;
        steps.push_back(std::move(s));
    }
    runOf(steps, chance(70) ? NAN : steps[0].p.fc + uniform(-0.3, 0.3) * steps[0].p.rate);
}

void loadOf(const WaveformParams& p) {
    Result e;
    std::string err;
    forgetPlayback();
    const auto t = Clock::now();
    const auto w = loadPlayback(p, err);
    if (w) {
        e.secs = secondsSince(t);
        e.columns = {part(w->s, false), part(w->s, true), {w->peak, w->outPeak}, {(double)w->fileSamples, w->fileRate}};
        err.clear();
    }
    e.texts = {err};
    const double tol = w ? 2e-6 * w->peak : 0;
    judge(p.playPath + " " + describeParams(p), e, fromRust(Op::SiggenLoad, p), {tol, tol, tol});
}
void loads() {
    WaveformParams p = waveform((int)GenMode::Playback);
    if (chance(5)) p.playFp.headerBytes = -1;
    if (chance(3)) p.playPath.clear();
    loadOf(p);
}

Column loaded(double secs, double fileSecs, double peak, double outPeak, int64_t n) { return {secs, fileSecs, peak, outPeak, (double)n}; }
void previewOf(const SigPreviewReq& q) {
    const auto t = Clock::now();
    const auto r = computeSigPreview(q, [] { return false; });
    Result e;
    e.secs = secondsSince(t);
    e.texts = {r->error};
    Column items, plays, play(5);
    for (const auto& i : r->chainItems) {
        const Column c = i.error.empty() ? loaded(i.seconds, i.fileSeconds, i.peakDb, i.outPeakDb, i.samples) : Column(5);
        items.insert(items.end(), c.begin(), c.end());
        e.texts.push_back(i.error);
    }
    if (q.p.mode == GenMode::Playback && r->error.empty())
        play = loaded(r->playSeconds, r->fileSeconds, r->playPeakDb, r->playOutPeakDb, std::llround(r->playSeconds * q.p.rate));
    add(plays, r->chainPlays);
    e.columns = {r->t, r->mag, r->i, r->q, r->sweepT, r->sweepF, r->sweepDb, r->f, r->db, {r->rbw, (double)r->hold, r->passSeconds}, play, items, plays};
    Result got = fromRust(Op::SiggenPreview, q.p, q.train);
    // The spectrum: near the rounding errors of the FFT, the same error is more dB.
    if (got.columns.size() == e.columns.size() && got.columns[8].size() == r->db.size()) {
        double top = -1000;
        for (const double v : r->db) top = std::max(top, v);
        for (size_t i = 0; i < r->db.size(); ++i) {
            const double a = r->db[i], b = got.columns[8][i], error = std::pow(10.0, (top - 120) / 20);
            if (std::fabs(std::pow(10.0, a / 20) - std::pow(10.0, b / 20)) <= error) got.columns[8][i] = a;
        }
    }
    judge(std::string(q.train ? "train, " : "") + describeParams(q.p), e, got,
          {1e-12, 2e-6, 2e-6, 2e-6, 1e-12, 1e-6, 1e-9, 1e-6, 2e-3, 1e-9, 1e-4, 1e-4});
}
void previews() {
    const SigPreviewReq q{waveform(), chance(50)};
    if (checkParams(q.p).ok()) previewOf(q);
}

std::string readAll(const std::string& path) {
    std::ifstream f(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(f), {}};
}
// One side at a time: both write the same names. The samples are columns here.
void files() {
    const WaveformParams p = waveform();
    // An end after about a million samples; a waveform without a next event would never end by a count.
    FileGenConfig c;
    c.rec.exactPath = tmpDir + "/out";
    c.rec.container = (FileContainer)below(3);
    c.rec.blue.framed = c.rec.container == FileContainer::Blue && chance(50);
    c.rec.blue.frame = c.rec.blue.framed ? 1 + (int)below(300) : 0;
    c.rec.startTime = 1767225600.25;
    c.fmt = (SampleFormat)below((size_t)SampleFormat::Count);
    c.seconds = chance(5) ? 0 : uniform(1e-5, 0.1);
    c.pulses = chance(50) ? 1 + (int64_t)below(20) : 0;
    c.annotatePulses = chance(70);
    const auto finish = [&](Result& r) {
        // [error, data path, metadata path] become the texts and the samples.
        if (r.texts.size() < 3) return;
        for (size_t k = 1; k < 3; ++k) {
            const std::string path = r.texts[k];
            if (path.empty()) continue;
            std::string all = readAll(path);
            os::removeFile(path);
            if (k == 2) {
                r.texts.push_back(all);
                continue;
            }
            const size_t bps = (size_t)formatBytesPerSample(c.fmt), n = r.columns.empty() ? 0 : (size_t)r.columns[0][0];
            const size_t head = c.rec.container == FileContainer::Blue ? 512 : 0;
            if (all.size() < head + n * bps) {
                r.texts.push_back("the file is too short");
                continue;
            }
            FormatParams fp;
            fp.fmt = c.fmt == SampleFormat::CU8 && head ? SampleFormat::CI8 : c.fmt;
            std::vector<std::complex<float>> x(n);
            decodeSamples(fp, (const uint8_t*)all.data() + head, (int64_t)n, x.data());
            r.columns.push_back(part(x, false));
            r.columns.push_back(part(x, true));
            r.texts.push_back(all.substr(0, head) + all.substr(head + n * bps));
        }
    };
    Result e;
    std::string err;
    {
        FileGenJob job;
        const auto t = Clock::now();
        if (job.start(p, c, err)) {
            while (job.status().active) std::this_thread::sleep_for(std::chrono::milliseconds(1));
            const auto st = job.status();
            e.secs = secondsSince(t);
            e.columns = {{(double)st.rec.samples, (double)st.rec.bytes, st.progress}};
            e.texts = {st.error, st.rec.dataPath, st.rec.metaPath};
        } else {
            e.texts = {err};
        }
    }
    finish(e);
    Result got = fromRust(Op::SiggenFile, p, c.rec.exactPath, c.rec.container, c.rec.blue.frame, c.fmt, c.seconds, c.pulses, c.annotatePulses, c.rec.startTime);
    finish(got);
    // A value halfway between two steps can round either way.
    const double lsb = c.fmt == SampleFormat::CI16 ? 1.001 / 32768 : c.fmt == SampleFormat::CI8 || c.fmt == SampleFormat::CU8 ? 1.001 / 127 : 4e-6;
    judge(std::string(formatName(c.fmt)) + ", " + std::to_string(c.pulses) + " events, " + std::to_string(c.seconds) + " s: " + describeParams(p), e, got, {0, lsb, lsb});
}

void texts() {
    WaveformParams p = waveform();
    double* const d[] = {&p.rate, &p.offset, &p.ampDb, &p.driftHzPerSec, &p.fFrom, &p.fTo, &p.aFrom, &p.aTo, &p.pri, &p.pw, &p.jitterPct,
                         &p.burstGap, &p.startDelay, &p.chirpBw, &p.playRate, &p.playStart, &p.playLen, &p.playGap, &p.snrDb, &p.dcI, &p.iqGainDb, &p.linewidth};
    if (chance(40)) *d[below(std::size(d))] = pick({0.0, -1.0, 1e-9, 123456789.125, 0.05, 1e11, -0.0});
    if (chance(20)) p.playPath = pick<const char*>({"", "/a \"b\"\\c", "\xc3\xa9/\xff.iq", "/dir/"});
    if (chance(10)) p.chain.clear();
    Result e;
    e.texts = {message(describeParams(p)), paramsJson(p), eventName(p)};
    judge("texts", e, fromRust(Op::SiggenText, p));
}

void limits() {
    const auto bands = [&] {
        std::string s = pick<const char*>({"", "902M:928M", "2.4G:2.4835G,902M:928M", "1G:2G,3G:4G,5G:6G", "915M:950M", "1M:6G", "0:1k"});
        if (chance(20) && !s.empty()) s[below(s.size())] = pick({':', ',', '-', 'x', '9', ' ', '\xff'});
        return s;
    };
    const auto gain = [&] { return pick({(double)NAN, 0.0, 30.0, 12.345, -5.0}); };
    const std::string s[2] = {bands(), bands()};
    const double g[2] = {gain(), gain()};
    const double fc = pick({915e6, 902e6, 2.44e9, 1.5e9, 5e9, 0.0, 927.8e6}), rate = pick({1e6, 20e6, 0.0, 2e9}), db = pick({0.0, 12.345, 30.0, 30.25, (double)NAN});
    Result e;
    TxLimits l[2];
    for (int k = 0; k < 2; ++k) {
        std::string err;
        l[k].maxGain = g[k];
        if (!s[k].empty() && !parseTxBands(s[k], l[k].allow, err)) l[k].allow.clear();
        else err.clear();
        e.texts.push_back(message(err));
    }
    const TxLimits both = txLimitsStrictest(l[0], l[1]);
    e.texts.push_back(describeTxLimits(both));
    std::string err;
    e.texts.push_back(txFreqAllowed(both, fc, rate, err) ? "" : err);
    e.texts.push_back(txGainAllowed(both, db, err) ? "" : err);
    judge("\"" + s[0] + "\" \"" + s[1] + "\"", e, fromRust(Op::SiggenLimits, s, g, fc, rate, db));
}

// The simulated receiver runs in real time, so several run side by side. 2.3 s
// have all its signals: the bursts, the chirp and the fade.
void simulators() {
    struct Run {
        StreamConfig cfg;
        double fc = 0;
        std::vector<uint8_t> bytes;
        size_t blocks = 0, block = 0;
        std::thread th;
    };
    std::vector<Run> runs(6);
    for (Run& r : runs) {
        r.cfg.rate = pick({1e6, 2e6, 2.4e6, 250e3, 1.234567e6, 5e3});
        r.cfg.fc = pick({100e6, 0.0, 5.9e9, 433.92e6});
        r.cfg.gain = pick({30.0, 40.0, 0.0, 33.3, 60.0});
        r.fc = r.cfg.fc + (chance(50) ? 0.0 : uniform(-1, 1) * r.cfg.rate);
        r.th = std::thread([&r] {
            std::string err;
            const auto dev = openSimDevice(r.cfg, err);
            dev->setCenterFreq(r.fc, err);
            std::atomic<bool> gap{false};
            const auto data = [&](const uint8_t* s, int64_t n) {
                if (gap) return;
                r.bytes.insert(r.bytes.end(), s, s + n * 4);
                r.block = (size_t)n;
                ++r.blocks;
            };
            dev->start(data, [&](int64_t, const char*) { gap = true; }, err);
            std::this_thread::sleep_for(std::chrono::milliseconds(2300));
            dev->stop();
        });
    }
    for (Run& r : runs) r.th.join();
    for (const Run& r : runs) {
        std::string err, got;
        rust::call(Op::LiveSim, &got, err, r.cfg.rate, r.cfg.fc, r.fc, r.cfg.gain, r.blocks, r.block);
        ++compared;
        // A last bit of a phase moves a sample here and there by 1.
        size_t moved = 0, wrong = got.size() == r.bytes.size() ? 0 : 1;
        for (size_t i = 0; !wrong && i + 1 < got.size(); i += 2) {
            int16_t a = 0, b = 0;
            memcpy(&a, r.bytes.data() + i, 2);
            memcpy(&b, got.data() + i, 2);
            moved += a != b;
            if (std::abs(a - b) > 1) wrong = i + 1;
        }
        if (!wrong && moved <= got.size() / 2 / 100 && r.blocks) continue;
        ++different;
        printf("%s: rate %g fc %g/%g gain %g: %zu blocks, %zu values moved by 1, first wrong byte %zu (sizes %zu, %zu) %s\n", group.c_str(), r.cfg.rate,
               r.cfg.fc, r.fc, r.cfg.gain, r.blocks, moved, wrong, r.bytes.size(), got.size(), err.c_str());
    }
}

// --------------------------------------------------------------------------
int bench() {
    rng.seed(1);
    const Recording large = store("large", someSamples(20'000'000), {}, 2.5e6);
    printf("Milliseconds, the best of 5\n%-44s %9s %9s %7s\n", "", "C++", "Rust", "ratio");
    bool slower = false;
    auto row = [&](const char* what, const std::function<void()>& f) {
        double c = INFINITY, r = INFINITY;
        for (int i = 0; i < 5; ++i) {
            cppTime = rustTime = 0;
            f();
            c = std::min(c, cppTime);
            r = std::min(r, rustTime);
        }
        slower |= r > 1.05 * c;
        printf("%-44s %9.1f %9.1f %7.2f\n", what, c * 1e3, r * 1e3, r / c);
        fflush(stdout);
    };
    const int64_t n = 20'000'000;
    WaveformParams p, q;
    row("CW, 20 M samples", [&] { runOf({{p, n}}, NAN); });
    q = p, q.linewidth = 100;
    row("CW with a linewidth", [&] { runOf({{q, n}}, NAN); });
    q = p, q.noise = true;
    row("CW with noise", [&] { runOf({{q, n}}, NAN); });
    q = p, q.fSweep = SweepShape::Triangle, q.aSweep = SweepShape::RampUp;
    row("CW sweep", [&] { runOf({{q, n}}, NAN); });
    q = p, q.mode = GenMode::Pulsed;
    row("pulses, 1 % duty", [&] { runOf({{q, n}}, NAN); });
    q.pw = 0.8e-3, q.intra = IntraMod::LfmUp;
    row("chirps, 80 % duty", [&] { runOf({{q, n}}, NAN); });
    q = p, q.mode = GenMode::Playback, q.playPath = large.path, q.rate = 2.5e6;
    row("playback", [&] { runOf({{q, n}}, NAN); });
    row("load 20 M samples", [&] { loadOf(q); });
    q.playRate = 2.5e6, q.rate = 2e6;
    row("load and resample, 2.5 to 2 MS/s", [&] { loadOf(q); });
    q.rate = 3e6;
    row("load and resample, 2.5 to 3 MS/s", [&] { loadOf(q); });
    row("preview, playback", [&] { previewOf({q, false}); });
    q = p, q.mode = GenMode::Pulsed, q.fSweep = SweepShape::RampUp, q.sweepPeriod = 5;
    row("preview, pulsed sweep", [&] { previewOf({q, false}); });
    if (slower) printf("Rust is slower in at least one row (more than 5 %%)\n");
    return different ? 1 : 0;
}
}  // namespace

int main(int argc, char** argv) {
    const std::vector<std::pair<std::string, void (*)()>> groups{{"run", runs}, {"load", loads}, {"preview", previews}, {"file", files}, {"text", texts}, {"limits", limits}, {"sim", simulators}};
    std::vector<std::string> only;
    uint64_t seed = 1;
    bool times = false;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        if (a == "--seconds" && i + 1 < argc) seconds = atof(argv[++i]);
        else if (a == "--seed" && i + 1 < argc) seed = strtoull(argv[++i], nullptr, 10);
        else if (a == "--bench") times = true;
        else only.push_back(a);
    }
    tmpDir = os::makeTempDir("wvt_parity_siggen_");
    if (tmpDir.empty()) {
        printf("cannot make a temporary folder\n");
        return 2;
    }
    int failed = 0;
    if (times) failed = bench();
    else
        for (const auto& [name, run] : groups) {
            if (!only.empty() && std::find(only.begin(), only.end(), name) == only.end()) continue;
            rng.seed(seed);
            recordings.clear();
            makeRecordings();
            group = name;
            compared = different = filled = 0;
            cppTime = rustTime = 0;
            const auto end = Clock::now() + std::chrono::duration<double>(seconds);
            while (Clock::now() < end) run();
            failed += different > 0;
            printf("  [%s] %s: %ld comparisons (%ld with samples), %ld different; %.0f ms in C++, %.0f ms in Rust\n", different ? "FAIL" : " ok ",
                   name.c_str(), compared, filled, different, cppTime * 1e3, rustTime * 1e3);
            fflush(stdout);
        }
    os::removeTree(tmpDir);
    return failed ? 1 : 0;
}
