// Compares the C++ radio drivers with their Rust port on a simulated library (rust/sim):
// both get the same random settings, devices and failures. The calls to the library, the
// texts, the log lines and the samples must be the same.
//
//   parity_radio [--seconds S] [--seed N] [GROUP...]
//
// Exit status is nonzero when anything differs.
#include <algorithm>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <functional>
#include <iterator>
#include <mutex>
#include <random>
#include <string>
#include <utility>
#include <vector>

#include "common/log.h"
#include "common/os.h"
#include "device/sdr_device.h"
#include "radio.h"

namespace {
using Clock = std::chrono::steady_clock;

std::mt19937_64 rng;
size_t below(size_t n) { return (size_t)(rng() % n); }
bool chance(int percent) { return (int)below(100) < percent; }
template <class T>
T pick(std::initializer_list<T> v) { return v.begin()[below(v.size())]; }

std::string callsPath, logPath;
FILE* logStream = nullptr;
double seconds = 1.5;
bool unplugged = false;  // the simulator ends its streams

std::string fileText(const std::string& path) {
    std::ifstream in(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>()};
}
std::string num(double v) {
    char s[64];
    snprintf(s, sizeof s, "%.17g", v);
    return s;
}

// Empties a file that something else has open for appending.
void clearFile(const std::string& path) { std::ofstream(path, std::ios::binary | std::ios::trunc); }

// What a run did, as text.
struct Run {
    std::string text;
    void line(const std::string& what, const std::string& v) { text += what + ": " + v + "\n"; }
    void list(const std::vector<DeviceInfo>& v) {
        for (const auto& d : v) line("device", d.driver + " | " + d.args + " | " + d.label + " | " + d.product + " | " + d.serial);
    }
    void state(const SdrDevice& d) {
        const GainRange g = d.gainRange();
        std::string steps;
        for (double s : g.steps) steps += " " + num(s);
        line("state", num(d.centerFreq()) + " " + num(d.sampleRate()) + " " + formatName(d.format()) + " '" + d.description() +
                          "' '" + d.notes() + "' '" + d.fatalError() + "' " + (d.usesRetuneMark() ? "marks" : "no marks"));
        line("gains", num(g.min) + " " + num(g.max) + " " + num(g.step) + (g.agc ? " agc " : " ") + g.label + " " + g.unit + steps);
    }
};

// The mean power in dB, for a simulator whose noise goes on from one run to the next. The
// levels are whole numbers or far from the next one.
std::string power(const std::string& ci16) {
    double sum = 0;
    const size_t n = ci16.size() / 2;
    for (size_t i = 0; i < n; ++i) {
        int16_t v;
        memcpy(&v, ci16.data() + 2 * i, 2);
        sum += (double)v * v;
    }
    const double db = 10 * std::log10(sum / (double)std::max<size_t>(1, n / 2) / (32767.0 * 32767.0) + 1e-12);
    return db < -85 ? "silence" : std::to_string((int)std::floor(db + 0.3)) + " dB";
}

struct Step {
    int kind;
    double value;
};

// Starts the stream and takes its first `want` bytes. Gives them as text, or the error that
// ended the stream. `restarts`: a change of the device starts its stream again, so `during`
// is done, and the samples after it count too.
// A device that will be unplugged streams until then: what comes first would depend on the time.
std::string stream(SdrDevice& d, size_t want, bool restarts, const Step& during) {
    if (unplugged) want = (size_t)1 << 40;
    std::mutex m;
    std::condition_variable cv;
    std::string got, gaps, err;
    d.setRetuneMark([&](double fc) {
        std::lock_guard<std::mutex> lk(m);
        gaps += " mark " + num(fc);
    });
    const bool ok = d.start(
        [&](const uint8_t* p, int64_t n) {
            std::lock_guard<std::mutex> lk(m);
            if (got.size() < want) got.append((const char*)p, (size_t)n * (size_t)formatBytesPerSample(d.format()));
            cv.notify_one();
        },
        [&](int64_t lost, const char* why) {
            std::lock_guard<std::mutex> lk(m);
            gaps += " gap " + std::to_string(lost) + " " + why;
        },
        err);
    if (!ok) {
        d.setRetuneMark({});
        return "error: " + err;
    }
    const auto wait = [&] {
        std::unique_lock<std::mutex> lk(m);
        const auto end = Clock::now() + std::chrono::seconds(5);
        while (got.size() < want && Clock::now() < end && d.fatalError().empty()) cv.wait_for(lk, std::chrono::milliseconds(5));
    };
    wait();
    std::string before;
    if (restarts && d.fatalError().empty()) {
        before = power(got) + ", then " + (during.kind == 0 ? "tuned" : "level") + " " + num(during.value) + ": ";
        const bool changed = during.kind == 0 ? d.setCenterFreq(during.value, err) : d.setGain(false, during.value, err);
        before += changed ? "ok " : err + " ";
        {
            std::lock_guard<std::mutex> lk(m);
            got.clear();
        }
        wait();
    }
    const std::string fatal = d.fatalError();
    d.stop();
    d.setRetuneMark({});
    if (fatal.empty() && got.size() < want) return before + "too few samples";
    if (restarts) return before + (fatal.empty() ? power(got) : fatal) + gaps + " streamed";
    const size_t n = std::min(want, got.size());
    return std::to_string(n) + " bytes, hash " + std::to_string(std::hash<std::string>()(got.substr(0, n))) + gaps + " " + fatal + " streamed";
}

using Open = std::function<std::unique_ptr<SdrDevice>(const StreamConfig&, std::string&)>;
using List = std::function<void(std::vector<DeviceInfo>&)>;

struct Driver {
    std::string name;
    Open cpp, rust;
    List cppList, rustList;
    std::string sim;                          // the variables of the simulator begin with this
    bool restarts;                            // a change of the device starts its stream again
    std::vector<double> fcs;                  // to tune to
    std::function<StreamConfig()> settings;   // random settings, and the environment
};

// The log has times in it: "12 ms" becomes "# ms".
std::string maskTimes(const std::string& s) {
    std::string out;
    for (size_t i = 0; i < s.size();) {
        size_t j = i;
        while (j < s.size() && isdigit((unsigned char)s[j])) ++j;
        if (j > i && s.compare(j, 3, " ms") == 0) out += '#';
        else out += s.substr(i, std::max<size_t>(j - i, 1));
        i = std::max(j, i + 1);
    }
    return out;
}

std::string run(const Open& open, const List& list, bool restarts, const StreamConfig& c, const std::vector<Step>& steps) {
    clearFile(callsPath);
    fflush(logStream);
    clearFile(logPath);
    Run r;
    std::vector<DeviceInfo> all;
    list(all);
    r.list(all);
    std::string err;
    if (auto d = open(c, err)) {
        r.state(*d);
        for (const Step& s : steps) {
            err.clear();
            bool ok = true;
            switch (s.kind) {
                case 0: ok = d->setCenterFreq(s.value, err); break;
                case 1: ok = d->setGain(false, s.value, err); break;
                case 2: ok = d->setGain(true, s.value, err); break;
                default: r.line("stream", stream(*d, (size_t)s.value, restarts, steps.back())); break;
            }
            r.line("step " + std::to_string(s.kind) + " " + num(s.value), ok ? "ok" : err);
            r.state(*d);
        }
    } else {
        r.line("error", err);
    }
    logFlush();
    fflush(logStream);
    return r.text + "calls:\n" + fileText(callsPath) + "log:\n" + maskTimes(fileText(logPath));
}

void setOrUnset(const std::string& name, const std::string& v) {
    if (v.empty()) os::unsetEnv(name.c_str());
    else os::setEnv(name.c_str(), v.c_str());
}

StreamConfig bbSettings() {
    const std::string v = "WVT_BB_SIM";
    setOrUnset(v + "_NONE", chance(5) ? "1" : "");
    setOrUnset(v + "_FAIL",
               chance(70) ? "" : pick<std::string>({"OpenDevice", "GetSerialNumber", "GetDeviceType", "GetSerialNumberList2", "ConfigureIO",
                                                    "ConfigureIQDataType", "ConfigureIQCenter", "ConfigureRefLevel", "ConfigureGainAtten",
                                                    "ConfigureIQ", "Initiate", "QueryIQParameters", "GetIQUnpacked"}));
    unplugged = chance(10);
    setOrUnset(v + "_UNPLUG", unplugged ? "0.02" : "");
    StreamConfig c;
    c.driver = "bb";
    c.args = pick<std::string>({"", "", "", "", "12345678", "12345678", "999", "abc", "0", "-1", "12x"});
    c.fc = pick<double>({100e6, 100e6, 100.1e6, 2.4e9, 9e3, 6.4e9, 7e9, 0});
    c.rate = pick<double>({40e6, 10e6, 9e6, 2.5e6, 1.25e6, 625e3, 1e6});
    c.gain = pick<double>({-20, -20, 0, 20, 30, -40, -130, -200});
    c.bandwidth = chance(60) ? 0 : pick<double>({50e6, 1e6, 200e3, 27e6});
    c.bbAtten = (int)below(7) - 2;
    c.bbAmp = (int)below(7) - 2;
    c.extRef = chance(30);
    return c;
}

StreamConfig rtlsdrSettings() {
    const std::string v = "WVT_RTLSDR_SIM";
    setOrUnset(v, pick<std::string>({"", "", "none", "A,B", "-", "7,7,-,1"}));
    setOrUnset(v + "_FAIL",
               chance(70) ? "" : pick<std::string>({"open", "set_freq_correction", "set_direct_sampling", "set_bias_tee", "set_sample_rate",
                                                    "set_center_freq", "set_tuner_gain_mode", "set_tuner_gain", "get_tuner_gains",
                                                    "reset_buffer", "read_async"}));
    unplugged = chance(10);
    setOrUnset(v + "_UNPLUG", unplugged ? "0.02" : "");
    StreamConfig c;
    c.driver = "rtlsdr";
    c.args = pick<std::string>({"", "", "", "A", "B", "1", "0", "7", "3", "x", "-1", "00000001"});
    c.fc = pick<double>({100e6, 100e6, 7.1e6, 1.09e9, 1.7661e9, 2e9, -1, 5e9, 433.92e6 + 0.5});
    c.rate = pick<double>({2.4e6, 2.4e6, 3.2e6, 1e6, 2.048e6, 250e3, 1.23456789e6, 5e6});
    c.agc = chance(20);
    c.gain = pick<double>({30, 0, 49.6, 100, -5, 14.05, 20.7});
    c.biasTee = chance(20);
    c.directSampling = chance(70) ? 0 : (int)below(3);
    c.ppm = chance(70) ? 0 : (int)below(201) - 100;
    return c;
}

const std::vector<Driver> drivers = {
#ifdef WVT_HAVE_RTLSDR
    {"rtlsdr", openRtlSdrDevice, rust::openRadio, enumerateRtlSdr,
     [](std::vector<DeviceInfo>& out) { rust::listRadios("rtlsdr", out); }, "WVT_RTLSDR_SIM", false,
     {100.1e6, 99.9e6, 2e9, -5, 868e6}, rtlsdrSettings},
#endif
#ifdef WVT_HAVE_BB
    {"bb", openBbDevice, rust::openRadio, enumerateBb, [](std::vector<DeviceInfo>& out) { rust::listRadios("bb", out); },
     "WVT_BB_SIM", true, {100.1e6, 100e6, 7e9, -5, 868e6, 5.8e9}, bbSettings},
#endif
};
}  // namespace

int main(int argc, char** argv) {
    std::vector<std::string> chosen;
    uint64_t seed = 1;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        if (a == "--seconds" && i + 1 < argc) seconds = atof(argv[++i]);
        else if (a == "--seed" && i + 1 < argc) seed = strtoull(argv[++i], nullptr, 10);
        else chosen.push_back(a);
    }
    const std::string base = os::joinPath(os::tempDir(), "wvt_parity_radio_" + std::to_string(os::processId()));
    callsPath = base + "_calls";
    logPath = base + "_log";
    logStream = fopen(logPath.c_str(), "ab");
    if (!logStream) {
        printf("cannot write %s\n", logPath.c_str());
        return 1;
    }
    LogConfig lc;
    lc.console = LogLevel::Debug;
    lc.file = false;
    lc.consoleStream = logStream;
    logInit(lc);

    bool failed = false;
    size_t known = 0;
    for (const Driver& d : drivers) {
        if (!chosen.empty() && std::find(chosen.begin(), chosen.end(), d.name) == chosen.end()) continue;
        ++known;
        rng.seed(seed);
        os::setEnv((d.sim + "_LOG").c_str(), callsPath.c_str());
        long compared = 0, opened = 0, streamed = 0, different = 0;
        for (const auto start = Clock::now(); std::chrono::duration<double>(Clock::now() - start).count() < seconds;) {
            const StreamConfig c = d.settings();
            std::vector<Step> steps;
            for (size_t k = below(4); k > 0; --k) {
                const int kind = (int)below(4);
                const double fc = d.fcs[below(d.fcs.size())];
                const double gain = d.restarts ? pick<double>({-20, 0, 20, -40, -130}) : (double)below(60) - 5;
                steps.push_back({kind, kind == 0 ? fc : kind == 3 ? pick<double>({1000, 40000}) : gain});
            }
            const std::string cpp = run(d.cpp, d.cppList, d.restarts, c, steps), rust = run(d.rust, d.rustList, d.restarts, c, steps);
            ++compared;
            opened += cpp.find("state: ") != std::string::npos;
            streamed += cpp.find(" streamed") != std::string::npos;
            if (cpp != rust && ++different <= 5) printf("  [FAIL] %s\n--- C++\n%s--- Rust\n%s\n", d.name.c_str(), cpp.c_str(), rust.c_str());
        }
        printf("%-8s %6ld compared, %ld different (%ld opened, %ld streamed)\n", d.name.c_str(), compared, different, opened, streamed);
        failed = failed || different || !streamed;
    }
    logShutdown();
    fclose(logStream);
    os::removeFile(callsPath);
    os::removeFile(logPath);
    if (known < std::max<size_t>(1, chosen.size())) printf("unknown group\n");
    return failed || known < std::max<size_t>(1, chosen.size());
}
