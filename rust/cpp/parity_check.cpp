// Compares the C++ modules with their Rust ports: the same input, then the
// same result, error text, log lines and output files, byte for byte. It links
// the original C++ files, not the ones in this folder.
//
// Known differences, which the comparison leaves out:
//  - A byte that is not UTF-8 shows as U+FFFD in Rust's error texts and log
//    lines. Data, paths and files keep every byte.
//  - What C++ leaves to the system: a time outside the years 1903 to 9999 or
//    with a number too long for an int, and a sweep whose sample count does not
//    fit in 64 bits.
//  - How far the recorder's writer was behind (it depends on the time).
//
//   parity_check CORPUS_DIR [--seconds S] [--seed N] [GROUP...]
//
// The inputs are the seeds of tools/fuzz/corpus, more seeds here, and random
// changes to them, for S seconds in each group. Exit status is nonzero when
// anything differs.
#include <algorithm>
#include <chrono>
#include <complex>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <functional>
#include <iterator>
#include <limits>
#include <random>
#include <string>
#include <vector>

#include "common/log.h"
#include "common/os.h"
#include "common/ui_util.h"
#include "io/recorder.h"
#include "io/sigmf_annotate.h"
#include "io/wav_writer.h"
#include "siggen/siggen.h"
#include "wvt_rust.h"

namespace wire {
template <class A>
void fields(A& a, ChainItem& c) {
    a.all(c.path, c.fp, c.fileRate, c.start, c.len, c.offset, c.keepLevel, c.ampDb, c.repeats, c.gapAfter);
}
template <class A>
void fields(A& a, WaveformParams& p) {
    a.all(p.mode, p.rate, p.fc, p.offset, p.ampDb, p.phaseDeg, p.driftHzPerSec, p.fSweep, p.fFrom, p.fTo, p.sweepPeriod, p.fStep,
          p.fDwell, p.aSweep, p.aFrom, p.aTo, p.pri, p.pw, p.edge, p.rise, p.fall, p.priPattern, p.stagger, p.jitterPct, p.seed,
          p.burstPulses, p.burstGap, p.startDelay, p.intra, p.chirpBw, p.barkerLen, p.playPath, p.playFp, p.playRate, p.playStart,
          p.playLen, p.playLoop, p.playGap, p.chain, p.chainLoops, p.noise, p.snrDb, p.dcI, p.dcQ, p.iqGainDb, p.iqPhaseDeg,
          p.linewidth);
}
}  // namespace wire

namespace {
using rust::Op;
using Clock = std::chrono::steady_clock;

std::mt19937_64 rng;
size_t below(size_t n) { return n ? (size_t)(rng() % n) : 0; }
bool chance(int percent) { return (int)below(100) < percent; }
template <class T>
const T& pick(const std::vector<T>& v) { return v[below(v.size())]; }

std::string corpusDir, tmpDir, group;
double seconds = 1.5;
long compared = 0, succeeded = 0, different = 0;
FILE* logStream = nullptr;

std::string visible(const std::string& s) {
    std::string out;
    char x[8];
    for (const unsigned char c : s.substr(0, 600)) {
        if (c >= 32 && c < 127) out += (char)c;
        else out += (snprintf(x, sizeof x, "\\x%02x", c), x);
    }
    return s.size() > 600 ? out + " ..." : out;
}

std::string takeLog() {
    const long n = ftell(logStream);
    if (n <= 0) return {};
    std::string s((size_t)n, 0);
    rewind(logStream);
    s.resize(fread(s.data(), 1, s.size(), logStream));
    rewind(logStream);
    return s;
}

// What a call did: its result as a message or its error, its log lines, and
// the files it wrote.
struct Outcome {
    bool ok = true;
    std::string text, log, files;
    bool operator==(const Outcome&) const = default;
};
template <class... T>
std::string pack(const T&... v) {
    wire::Enc e;
    e.all(v...);
    return e.b;
}

using Run = std::function<bool(std::string& answer)>;  // false: `answer` is the error
std::string message(const std::string& s) { return rust::get<std::string>(Op::MessageText, s); }

Outcome outcome(const Run& f, const std::function<std::string()>& files) {
    Outcome o;
    takeLog();
    o.ok = f(o.text);
    if (!o.ok) o.text = message(o.text);
    o.log = message(takeLog());
    // How far the writer was behind depends on the time that each step took.
    if (const size_t at = o.log.find("high-water mark: "); at != std::string::npos) o.log.resize(at);
    if (files) o.files = files();
    return o;
}

void compare(const char* what, const std::string& input, const Run& cpp, Op op, const std::string& request,
             const std::function<void()>& before = {}, const std::function<std::string()>& files = {}) {
    if (before) before();
    const Outcome a = outcome(cpp, files);
    if (before) before();
    const Outcome b = outcome([&](std::string& r) { return rust::callRaw(op, request, r); }, files);
    ++compared;
    succeeded += a.ok;
    if (a == b) return;
    if (++different > 5) return;
    printf("  [FAIL] %s: %s\n    input: %s\n", group.c_str(), what, visible(input).c_str());
    const auto show = [](const char* name, const Outcome& o) {
        printf("    %s %s: %s\n", name, o.ok ? "ok" : "error", visible(o.text).c_str());
        if (!o.log.empty()) printf("         log: %s\n", visible(o.log).c_str());
        if (!o.files.empty()) printf("         files: %s\n", visible(o.files).c_str());
    };
    show("C++ ", a);
    show("Rust", b);
}
// The same for a function that has no errors. A macro, so that `expr` runs
// inside the comparison, which takes its log lines.
#define COMPARE_VALUE(what, input, expr, op, request) \
    compare(what, input, [&](std::string& r) { return r = pack(expr), true; }, op, request)

std::string readFile(const std::string& path) {
    std::ifstream f(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(f), {}};
}
void writeFile(const std::string& path, const std::string& s) { std::ofstream(path, std::ios::binary).write(s.data(), (std::streamsize)s.size()); }

std::vector<std::string> corpus(const std::string& name) {
    std::vector<std::string> out;
    for (const auto& e : std::filesystem::directory_iterator(corpusDir + "/" + name)) out.push_back(readFile(e.path().string()));
    if (out.empty()) {
        printf("no seeds in %s/%s\n", corpusDir.c_str(), name.c_str());
        exit(2);
    }
    std::sort(out.begin(), out.end());
    return out;
}

const std::vector<std::string> kJsonWords{
    "{", "}", "[", "]", ",", ":", "\"", "null", "true", "false", "0", "-1", "1e30", "-0", "1.5", "0.1", "1e400", "nan", "inf", "\\u00e9",
    "\\ud83d\\ude00", "\\ud800", "\\n", "\\", " ", "\n", "\xc3\xa9", "\xff", "[[[[[[[[", "]]]]]]]]", "{\"a\":", "9007199254740993", "4294967296",
    "0x10", "1e-320", "\"\"", "[]", "{}", "512", "1e6", "+1", ".5", "5.", "\t"};

// 0 to 4 changes to a seed.
std::string change(std::string s, const std::vector<std::string>& words) {
    for (size_t k = below(5); k > 0; --k) {
        const size_t at = below(s.size() + 1), n = std::min(below(12), s.size() - at);
        switch (below(6)) {
            case 0: if (at < s.size()) s[at] = (char)rng(); break;
            case 1: s.erase(at, n); break;
            case 2: s.insert(at, s.substr(below(s.size() + 1), below(24))); break;
            case 3: s.resize(at); break;
            case 4: s.insert(at, pick(words)); break;
            default: s.replace(at, n, pick(words));
        }
    }
    return s;
}
// Puts a random number in place of one of the numbers.
std::string changeNumber(std::string s) {
    std::vector<size_t> starts;
    for (size_t i = 1; i < s.size(); ++i)
        if (isdigit((unsigned char)s[i]) && strchr(" :[-,", s[i - 1])) starts.push_back(i);
    if (starts.empty()) return s;
    static const std::vector<std::string> numbers{"0", "1", "-1", "3", "16", "0.5", "1e6", "1e30", "2147483648", "9223372036854775807", "null", "\"x\"", "true", "-65536", "1048577"};
    const size_t at = pick(starts);
    size_t end = at;
    while (end < s.size() && strchr("0123456789.eE+-", s[end])) ++end;
    return s.replace(at, end - at, pick(numbers));
}

void forTime(const std::function<void()>& f) {
    const auto end = Clock::now() + std::chrono::duration<double>(seconds);
    while (Clock::now() < end)
        for (int i = 0; i < 20; ++i) f();
}

double anyDouble() {
    static const std::vector<double> some{0, -0.0, 1, -1, 0.1, 0.5, 1e-9, 1e-6, 1e-3, 2, 5, 10, 13, 999.9996, 1e3, 1e6, 2.4e6, 915e6, 1e21, 1e300, 5e-324,
                                          -400e3, 400e3, -6, NAN, INFINITY, -INFINITY};
    if (chance(60)) return pick(some);
    if (chance(50)) return std::uniform_real_distribution<double>(-1000, 1000)(rng);
    uint64_t bits = rng();
    double v;
    memcpy(&v, &bits, 8);
    return v;
}

// Outside the years 1903 to 9999: timegm fails on some systems.
bool oddTime(double t) { return t < -2.1e9 || t > 2.5e11; }

// --- the groups ------------------------------------------------------------

void json() {
    const auto seeds = corpus("json");
    forTime([&] {
        const std::string text = change(pick(seeds), kJsonWords);
        JsonValue v;
        compare("parseJson", text, [&](std::string& r) {
            std::string err;
            if (!parseJson(text, v, err)) return r = err, false;
            return r = pack(v), true;
        }, Op::JsonParse, pack(text));
        COMPARE_VALUE("jsonWrite", text, jsonWrite(v), Op::JsonWrite, pack(v));
        COMPARE_VALUE("jsonQuote", text, jsonQuote(text), Op::JsonQuote, pack(text));
        const double d = anyDouble();
        COMPARE_VALUE("jsonNumber", std::to_string(d), jsonNumber(d), Op::JsonNumber, pack(d));
    });
}

void numbers() {
    const auto seeds = corpus("parse_si");
    const std::vector<std::string> words{"k", "M", "G", "m", "u", "n", "p", "T", "Hz", "e", "E9", ".", "-", "+", "1", "915", " ", "\t", "inf", "nan", "0x1p3", "\xc2\xb5", "s", "dB", "1e999"};
    forTime([&] {
        std::string s = change(pick(seeds), words);
        s = s.c_str();  // up to a NUL
        compare("parseSI", s, [&](std::string& r) {
            double v = 0;
            if (!parseSI(s.c_str(), v)) return r = "", false;
            return r = pack(v), true;
        }, Op::ParseSI, pack(s));
        const double v = anyDouble();
        const int sig = 1 + (int)below(12);
        const std::string unit = pick(std::vector<std::string>{"Hz", "s", "S/s", "", "dB"});
        COMPARE_VALUE("fmtSI", std::to_string(v) + " " + unit + " " + std::to_string(sig), fmtSI(v, unit.c_str(), sig), Op::FmtSI, pack(v, unit, sig));
        const std::string t = change("2026-01-01T01:02:03.250Z", {"-", ":", "T", " ", "+5", "99", "1970", "2024-02-30", "1e3", "nan", "99999999999"});
        size_t run = 0, longest = 0;  // a number too long for an int is undefined in C++
        for (const char c : t) longest = std::max(longest, run = isdigit((unsigned char)c) ? run + 1 : 0);
        const int year = longest > 9 ? 0 : atoi(t.c_str());
        const double time = rust::get<double>(Op::ParseIsoTime, t);
        if (year > 1902 && year < 10000 && !std::isnan(time) && !oddTime(time)) COMPARE_VALUE("parseIsoTime", t, parseIsoTime(t), Op::ParseIsoTime, pack(t));
        const std::string f = change(pick(std::vector<std::string>{"cf32_le", "ci16_be", "CU8", "sc16", "rtl", "double", "ci32", "ri16_le"}), {"_be", "c", "8", "16", "I"});
        compare("parseFormatName", f, [&](std::string& r) {
            SampleFormat fmt = SampleFormat::CF32;
            bool be = false;
            if (!parseFormatName(f, fmt, be)) return r = "", false;
            return r = pack(fmt, be), true;
        }, Op::ParseFormatName, pack(f));
    });
}

void blueFiles() {
    std::vector<std::string> seeds;
    for (const auto& s : corpus("meta"))
        if (s.size() > 512) seeds.push_back(s.substr(1));
    blue::Header h;
    h.type = 2000;
    h.subsize = 16;
    h.dataSize = 512;
    h.xdelta = 1e-6;
    h.ydelta = 20e-6;
    h.extStart = 2;
    h.mainKeywords = {blue::textKeyword("RF_FREQ", "1e9"), blue::textKeyword("IO", "wvt")};
    const auto k = blue::serializeKeywords({blue::numberKeyword("COL_RF", 5e8), blue::textKeyword("TC_PREC", " 0.25 "), blue::textKeyword("X", "")});
    h.extSize = (int)k.size();
    const auto b = blue::serializeHeader(h);
    seeds.push_back(std::string(b.begin(), b.end()) + std::string(512, 7) + std::string(k.begin(), k.end()));
    const std::string path = tmpDir + "/x.tmp";
    const std::vector<std::string> words{std::string(4, 0), std::string("\1\0\0\0", 4), "BLUE", "IEEE", "EEEI", "CF", "CI", "SF", std::string(8, '\xff'), "RF_FREQ=2.4e9", "\x7f\xf0"};
    const size_t fields[] = {4, 8, 12, 24, 28, 32, 40, 48, 52, 56, 160, 164, 256, 264, 272, 276, 280, 288, 296, 1024, 1028};
    forTime([&] {
        std::string s = pick(seeds);
        if (chance(30)) s = change(s, words);
        // The changes that matter are in the header fields.
        for (size_t n = below(4); n > 0; --n) {
            const size_t at = fields[below(std::size(fields))];
            const std::string v = chance(50) ? pack((int64_t)below(3000)).substr(0, 4) : pack(anyDouble());
            if (at + v.size() <= s.size()) s.replace(at, v.size(), v);
        }
        const auto* p = (const uint8_t*)s.data();
        blue::Header h1;
        compare("parseHeader", s, [&](std::string& r) {
            std::string err;
            if (!blue::parseHeader(p, s.size(), h1, err)) return r = err, false;
            return r = pack(h1), true;
        }, Op::BlueParseHeader, pack(s));
        const uint64_t size = below(5000);
        COMPARE_VALUE("dataEnd", s, blue::dataEnd(h1, size), Op::BlueDataEnd, pack(h1, size));
        const auto head = blue::serializeHeader(h1);
        COMPARE_VALUE("serializeHeader", s, std::string(head.begin(), head.end()), Op::BlueSerializeHeader, pack(h1));
        const std::string ext = s.size() > 1024 ? s.substr(1024) : s;
        const bool be = chance(20);
        std::vector<blue::Keyword> keys;
        std::string err;
        const bool ok = blue::parseKeywords((const uint8_t*)ext.data(), ext.size(), be, keys, err);
        compare("parseKeywords", ext, [&](std::string& r) { return r = pack(ok ? std::string() : err, keys), true; }, Op::BlueParseKeywords, pack(ext, be));
        const auto text = blue::serializeKeywords(keys);
        COMPARE_VALUE("serializeKeywords", ext, std::string(text.begin(), text.end()), Op::BlueSerializeKeywords, pack(keys));
        for (const auto& key : keys) {
            compare("Keyword::number", pack(key), [&](std::string& r) {
                double v = 0;
                if (!key.number(v)) return r = "", false;
                return r = pack(v), true;
            }, Op::BlueKeywordNumber, pack(key));
        }
        writeFile(path, s);
        compare("readFile", s, [&](std::string& r) {
            blue::Header h2;
            std::string e;
            if (!blue::readFile(path, h2, e)) return r = e, false;
            return r = pack(h2), true;
        }, Op::BlueReadFile, pack(path));
        const auto guess = [&] {
            FileMetaGuess g = guessMeta(path);
            g.unreadable = message(g.unreadable);
            return g;
        };
        COMPARE_VALUE("guessMeta", s, guess(), Op::GuessMeta, pack(path));
    });
}

const char kSigmf[] = R"({"global": {"core:datatype": "ci16_le", "core:sample_rate": 1e6, "x:y": [1, {"a": null}]},
 "captures": [{"core:sample_start": 0, "core:frequency": 915e6, "core:datetime": "2026-01-01T01:02:03.250Z"}],
 "annotations": [{"core:sample_start": 50, "core:sample_count": 5, "core:freq_lower_edge": 2e6, "core:freq_upper_edge": 1e6, "core:label": "a", "core:generator": "wvt"},
  {"core:sample_start": 7, "core:comment": "c"}, {"core:label": "no start"}, {"core:sample_start": 7, "core:sample_count": -1, "core:freq_lower_edge": 5}]})";

void meta() {
    std::vector<std::string> names{"gqrx_20261020_135022_100000000_2400000_fc.raw", "x_2.4MSps_915MHz.cs16", "a 10 kHz 2 GSPS.iq", "r_250kSps.sigmf-data", "x.CU8"}, texts{kSigmf};
    for (const auto& s : corpus("meta")) {
        if (s.size() < 512) (s[0] & 1 ? texts : names).push_back(s.substr(1));
    }
    const std::vector<std::string> nameWords{"MHz", "msps", "S/s", ".", "_", "1", "2.5", "GHz", "k", ".raw", ".cf32", "gqrx_", "GQRX", " ", "\xc3\xa9", ".sigmf-meta"};
    const std::string file = tmpDir + "/m.sigmf-meta";
    forTime([&] {
        std::string name;
        for (const char c : change(pick(names), nameWords))
            if (c != '/' && c != 0) name += c;
        name = "/nonexistent-wvt/" + name.substr(0, 200);
        COMPARE_VALUE("guessMeta (name)", name, guessMeta(name), Op::GuessMeta, pack(name));
        const std::string text = chance(50) ? changeNumber(pick(texts)) : change(pick(texts), kJsonWords);
        writeFile(file, text);
        if (oddTime(rust::get<FileMetaGuess>(Op::GuessMeta, file).startTime)) return;
        FileMetaGuess g;
        const auto guess = [&] {
            g = guessMeta(file);
            if (!g.haveRate) g.rate = 0;  // C++ leaves a refused rate here; nothing reads it
            return g;
        };
        COMPARE_VALUE("guessMeta (SigMF)", text, guess(), Op::GuessMeta, pack(file));
        compare("metaReadable", text, [&](std::string& r) { return metaReadable(g, r); }, Op::MetaReadable, pack(g));
    });
}

void annotations() {
    const std::string file = tmpDir + "/a.sigmf-meta";
    std::vector<std::string> seeds{kSigmf, "{}", "{\"annotations\": null}", "[]", "{\"annotations\": [3, {\"core:sample_start\": 1}], \"annotations\": []}", "{\"annotations\": 1}"};
    forTime([&] {
        const std::string text = chance(50) ? changeNumber(pick(seeds)) : change(pick(seeds), kJsonWords);
        std::vector<SigmfAnnotation> add(below(3));
        for (auto& a : add) {
            a.start = (int64_t)below(100);
            if (chance(50)) a.count = (int64_t)below(1000);
            if (chance(50)) a.fLo = 1e6 + 0.1, a.fHi = 2e6;
            if (chance(50)) a.label = "sig \"1\"", a.comment = "caf\xe9";
        }
        const std::string gen = chance(80) ? "wvt" : "";
        compare("sigmfReplaceAnnotations", text, [&](std::string& r) {
            int removed = 0;
            std::string err;
            if (!sigmfReplaceAnnotations(file, gen, add, removed, err)) return r = err, false;
            return r = pack(removed), true;
        }, Op::SigmfReplace, pack(file, gen, add), [&] { writeFile(file, text); }, [&] { return readFile(file); });
        const std::string p = change("/d/x.sigmf-data", {".sigmf-meta", ".sigmf-data", "x"});
        COMPARE_VALUE("sigmfMetaPath", p, sigmfMetaPath(p), Op::SigmfMetaPath, pack(p));
    });
}

void sessions() {
    Session s;
    s.file = tmpDir + "/rec.cs16";
    s.fileRel = "rec.cs16";
    s.fp = {SampleFormat::CI16, 512, true, true};
    s.seg0 = 1.5;
    s.points = true;
    s.pt[0] = {MeasPlot::Waterfall, 2.15, 915.01e6};
    s.pt[1] = {MeasPlot::FM, 2.25, 0};
    s.bookmarks = {{"burst \"A\"", 2, 2.1}, {"tail", 8, 9}};
    std::string err;
    parseJson("{\"open\": true, \"x\": [1, null, \"a\"]}", s.analysis, err);
    const std::vector<std::string> seeds{sessionToJson(s), sessionToJson(Session{}), R"({"wvt_session": 1, "recording": {"path": "/x.cf32", "sample_rate": 1e6}})"};
    writeFile(s.file, "samples");
    const std::string file = tmpDir + "/rec.wvtsession.json", saved = tmpDir + "/s.wvtsession.json";
    long n = 0;
    forTime([&] {
        const std::string text = chance(70) ? changeNumber(pick(seeds)) : change(pick(seeds), kJsonWords);
        Session v;
        compare("sessionFromJson", text, [&](std::string& r) {
            std::string e;
            if (!sessionFromJson(text, file, v, e)) return r = e, false;
            return r = pack(v), true;
        }, Op::SessionFromJson, pack(text, file));
        COMPARE_VALUE("sessionToJson", text, sessionToJson(v), Op::SessionToJson, pack(v));
        COMPARE_VALUE("sessionRecording", text, sessionRecording(v), Op::SessionRecording, pack(v));
        const std::string p = change("/d.x/rec.v2.cf32", {".", "/", ".sigmf", ".sigmf-data", "..", "\\"});
        COMPARE_VALUE("defaultSessionPath", p, defaultSessionPath(p), Op::SessionPath, pack(p));
        if (++n % 8) return;
        writeFile(file, text);
        COMPARE_VALUE("isSessionFile", text, isSessionFile(file), Op::IsSession, pack(file));
        compare("loadSession", text, [&](std::string& r) {
            Session v2;
            std::string e;
            if (!loadSession(file, v2, e)) return r = e, false;
            return r = pack(v2), true;
        }, Op::SessionLoad, pack(file));
        const bool overwrite = chance(70);
        compare("saveSession", text, [&](std::string& r) { return saveSession(saved, v, overwrite, r); }, Op::SessionSave,
                pack(saved, v, overwrite), [&] { writeFile(saved, "old"); }, [&] { return readFile(saved); });
    });
}

void chains() {
    auto seeds = corpus("chain");
    seeds.push_back(R"({"wvt_chain": 1, "sample_rate": 2e6, "center_freq": 915e6, "loops": 3, "start_delay_s": 0.5, "items": [
 {"path": "a.cf32", "datatype": "ci16_be", "swap_iq": true, "header_bytes": 512, "file_rate": 1e6, "start_s": 1, "length_s": 2, "offset_hz": -1e3, "level_dbfs": -12.5, "repeats": 3, "gap_after_s": 0.1},
 {"path": "sub/b.cs16", "level_dbfs": null}, {"path": "~/c"}, {"path": "/abs/d.iq"}]})");
    const std::string file = tmpDir + "/x.wvtchain.json", saved = tmpDir + "/y.wvtchain.json";
    const std::vector<std::string> recordings{"/none/x_2MSps_915.5MHz.cs16", "/none/x_10MHz.cf32", "/none/x", "~/r_1MSps.iq"};
    forTime([&] {
        const std::string text = chance(60) ? changeNumber(pick(seeds)) : change(pick(seeds), kJsonWords);
        writeFile(file, text);
        WaveformParams p;
        p.fc = 915e6;
        const std::string before = pack(file, p);
        compare("loadChain", text, [&](std::string& r) {
            std::string e;
            if (!loadChain(file, p, e)) return r = e, false;
            return r = pack(p), true;
        }, Op::ChainLoad, before);
        const ParamCheck c = checkParams(p);
        compare("checkParams", text, [&](std::string& r) { return r = pack(c.errors, c.warnings), true; }, Op::CheckParams, pack(p));
        compare("saveChain", text, [&](std::string& r) { return saveChain(saved, p, r); }, Op::ChainSave, pack(saved, p), [&] { os::removeFile(saved); },
                [&] { return readFile(saved); });
        const std::string rec = pick(recordings);
        compare("makeChainItem", rec, [&](std::string& r) {
            std::string note;
            const ChainItem item = makeChainItem(rec, p, &note);
            return r = pack(item, note), true;
        }, Op::ChainItemFor, pack(rec, p));
    });
}

void params() {
    forTime([&] {
        WaveformParams p;
        p.mode = (GenMode)below(4);
        double* const d[] = {&p.rate, &p.offset, &p.ampDb, &p.driftHzPerSec, &p.fFrom, &p.fTo, &p.sweepPeriod, &p.fStep, &p.fDwell, &p.aFrom, &p.aTo, &p.pri,
                             &p.pw, &p.rise, &p.fall, &p.jitterPct, &p.burstGap, &p.startDelay, &p.chirpBw, &p.playRate, &p.playStart, &p.playLen, &p.playGap, &p.snrDb,
                             &p.dcI, &p.dcQ, &p.iqGainDb, &p.iqPhaseDeg, &p.linewidth};
        for (size_t n = below(5); n > 0; --n) *d[below(std::size(d))] = anyDouble();
        if (chance(40)) p.fSweep = (SweepShape)below(5);
        if (chance(30)) p.aSweep = (SweepShape)below(5);
        if (chance(40)) p.edge = (EdgeShape)below(4);
        if (chance(40)) p.priPattern = (PriPattern)below(3);
        if (chance(20)) p.stagger = std::vector<double>(below(3), anyDouble());
        if (chance(40)) p.intra = (IntraMod)below(5);
        if (chance(20)) p.barkerLen = (int)below(16);
        if (chance(20)) p.burstPulses = (int)below(5) - 1;
        if (chance(50)) p.playPath = "x";
        if (chance(10)) p.playFp.headerBytes = -1;
        if (chance(30)) p.noise = true;
        if (chance(10)) p.chainLoops = -1;
        p.chain.resize(below(3));
        for (auto& c : p.chain) {
            if (chance(80)) c.path = "y";
            double* const e[] = {&c.fileRate, &c.start, &c.len, &c.offset, &c.ampDb, &c.gapAfter};
            if (chance(50)) *e[below(6)] = anyDouble();
            c.keepLevel = chance(50);
            c.repeats = (int)below(3);
        }
        const double period = p.fSweep == SweepShape::Stepped ? 1e7 * p.fDwell * p.rate : p.sweepPeriod * p.rate;
        if (p.sweeping() && !(std::fabs(period) < 9e18)) return;
        const ParamCheck c = checkParams(p);
        const std::string want = pack(c.errors, c.warnings);
        compare("checkParams", pack(p), [&](std::string& r) { return r = want, true; }, Op::CheckParams, pack(p));
    });
}

// Equal bits, or both not a number (which NaN it is depends on the instructions).
bool sameFloats(const std::vector<std::complex<float>>& a, const std::vector<std::complex<float>>& b) {
    const auto same = [](float x, float y) { return memcmp(&x, &y, 4) == 0 || (std::isnan(x) && std::isnan(y)); };
    for (size_t i = 0; i < a.size(); ++i)
        if (!same(a[i].real(), b[i].real()) || !same(a[i].imag(), b[i].imag())) return false;
    return true;
}
void compareTrue(bool same, const std::string& what) {
    ++compared;
    ++succeeded;
    if (!same && ++different <= 5) printf("  [FAIL] %s: %s differs\n", group.c_str(), what.c_str());
}

void samples() {
    const std::string file = tmpDir + "/s.bin";
    forTime([&] {
        FormatParams fp;
        fp.fmt = (SampleFormat)below((size_t)SampleFormat::Count);
        fp.swapIQ = chance(50);
        fp.bigEndian = chance(50);
        const size_t n = 1 + below(600), bps = (size_t)formatBytesPerSample(fp.fmt);
        std::string b(n * bps, 0);
        for (char& c : b) c = (char)rng();
        std::vector<std::complex<float>> x(n), y(n);
        decodeSamples(fp, (const uint8_t*)b.data(), (int64_t)n, x.data());
        wvt_rust_decode(rust::format(fp), (const uint8_t*)b.data(), n, y.data());
        compareTrue(sameFloats(x, y), std::string("decode ") + formatName(fp.fmt));

        for (auto& v : x) v = {(float)(chance(5) ? anyDouble() : std::uniform_real_distribution<>(-1.1, 1.1)(rng)), (float)((double)below(65536) / 32768 - 1)};
        std::string p(n * bps, 0), q(n * bps, 0);
        encodeSamples(fp.fmt, x.data(), (int64_t)n, (uint8_t*)p.data());
        wvt_rust_encode((int)fp.fmt, x.data(), n, (uint8_t*)q.data());
        if (fp.fmt == SampleFormat::CF32 || fp.fmt == SampleFormat::CF64) {
            const FormatParams plain{fp.fmt};
            decodeSamples(plain, (const uint8_t*)p.data(), (int64_t)n, x.data());
            decodeSamples(plain, (const uint8_t*)q.data(), (int64_t)n, y.data());
            compareTrue(sameFloats(x, y), std::string("encode ") + formatName(fp.fmt));
        } else {
            compareTrue(p == q, std::string("encode ") + formatName(fp.fmt));
        }

        // A mapped file, with a header, and reads over both ends.
        if (chance(80)) return;
        writeFile(file, b);
        std::string err;
        const auto f = IqFile::open(file, err);
        std::atomic<bool> truncated{false};
        const WvtIqFile r = wvt_rust_iq_open((const uint8_t*)file.data(), file.size(), &truncated);
        fp.headerBytes = (int64_t)below(40) - 5;
        compareTrue(r.size == f->sizeBytes() && r.dataEnd == f->dataEnd() && wvt_rust_iq_num_samples(r.handle, rust::format(fp)) == f->numSamples(fp), "IqFile sizes");
        const int64_t start = (int64_t)below(2 * n) - (int64_t)(n / 2);
        f->read(fp, start, (int64_t)n, x.data());
        wvt_rust_iq_read(r.handle, rust::format(fp), start, n, y.data());
        compareTrue(sameFloats(x, y), "IqFile::read");
        wvt_rust_iq_close(r.handle);
    });
    for (const std::string& bad : {tmpDir + "/none", tmpDir}) {
        std::string err;
        std::atomic<bool> truncated{false};
        const bool opened = IqFile::open(bad, err) != nullptr;
        const WvtIqFile r = wvt_rust_iq_open((const uint8_t*)bad.data(), bad.size(), &truncated);
        compareTrue(!opened && !r.handle && err == std::string((const char*)r.error.data + 1, r.error.len - 1), "IqFile::open error: " + err);
        wvt_rust_free(r.error);
    }
}

void recordings() {
    const std::string base = tmpDir + "/rec";
    const auto clean = [&] {
        for (const auto& e : std::filesystem::directory_iterator(tmpDir))
            if (e.path().filename().string().rfind("rec", 0) == 0) os::removeFile(e.path().string());
    };
    const auto files = [&] {
        std::vector<std::string> names;
        for (const auto& e : std::filesystem::directory_iterator(tmpDir))
            if (e.path().filename().string().rfind("rec", 0) == 0) names.push_back(e.path().string());
        std::sort(names.begin(), names.end());
        std::string all;
        for (const auto& n : names) all += n + "=" + readFile(n) + "\n";
        return all;
    };
    const auto end = Clock::now() + std::chrono::duration<double>(2 * seconds);
    while (Clock::now() < end) {
        RecordConfig c;
        c.exactPath = base;
        c.container = (FileContainer)below(3);
        c.blue.framed = chance(50);
        c.blue.frame = (int)below(300);
        c.cf32 = chance(30);
        const bool limited = chance(30);
        if (limited) (chance(50) ? c.maxSeconds : c.maxBytes) = chance(50) ? 0.01 : 2000;
        if (chance(50)) c.description = "a \"test\" \xc3\xa9";
        c.startTime = chance(30) ? -1 : 1767225600.1234 + (double)below(1000) / 7;
        if (chance(30)) c.extraGlobal = "\"x:y\": 1";
        RecordSource s;
        s.fmt = (SampleFormat)below((size_t)SampleFormat::Count);
        s.rate = pick(std::vector<double>{1e4, 1e6, 2.4e6, 1e6 / 3});
        s.fc = pick(std::vector<double>{0, 915e6, 433.92e6, 1e8 / 3});
        if (chance(50)) s.hw = "sim";
        if (chance(50)) s.startAt = (int64_t)below(3000);
        // With a limit the writer can end before the notes: leave them out.
        const bool notes = !limited && chance(50);
        std::string parts[3];
        for (auto& p : parts) {
            p.resize(below(2000) * (size_t)formatBytesPerSample(s.fmt));
            for (char& ch : p) ch = (char)rng();
        }
        const auto bytes = [&](int k) { return (const uint8_t*)parts[k].data(); };
        const auto count = [&](int k) { return (int64_t)(parts[k].size() / (size_t)formatBytesPerSample(s.fmt)); };
        compare("Recorder", std::string(containerName(c.container)) + " " + formatName(s.fmt), [&](std::string& r) {
            auto ring = std::make_shared<SampleRing>(1 << 16, formatBytesPerSample(s.fmt));
            ring->push(bytes(0), count(0));
            Recorder rec;
            std::string err;
            if (!rec.start(ring, s, c, err)) return r = err, false;
            ring->push(bytes(1), count(1));
            if (notes) {
                ring->noteGap(7, "overflow");
                rec.annotate(ring->written() - 5, 3, "a \"label\"");
                ring->noteGap(-1, "unknown");
            }
            ring->push(bytes(2), count(2));
            rec.stop();
            const auto st = rec.status();
            r = pack(st.dataPath, st.stopReason, st.failed, st.samples, st.bytes, st.dropped, st.gaps);
            return true;
        }, Op::Record, pack(c.exactPath, c.container, c.blue.framed, c.blue.frame, c.cf32, c.maxSeconds, c.maxBytes, c.description, c.startTime, c.extraGlobal,
                            s.fmt, s.rate, s.fc, s.hw, s.startAt, parts, notes), clean, files);

        std::vector<double> audio(below(3000));
        for (double& v : audio) v = (float)(chance(3) ? anyDouble() : std::uniform_real_distribution<>(-1.2, 1.2)(rng));
        const std::string wav = base + ".wav";
        compare("WavWriter", "", [&](std::string& r) {
            WavWriter w;
            const std::vector<float> f(audio.begin(), audio.end());
            return w.open(wav, 1000, r) && w.write(f.data(), f.size(), r);
        }, Op::Wav, pack(wav, 1000, audio), clean, files);
    }
    clean();
}
}  // namespace

int main(int argc, char** argv) {
    const std::vector<std::pair<std::string, void (*)()>> groups{{"json", json}, {"numbers", numbers}, {"blue", blueFiles}, {"meta", meta}, {"annotations", annotations},
        {"session", sessions}, {"chain", chains}, {"params", params}, {"samples", samples}, {"recorder", recordings}};
    std::vector<std::string> only;
    uint64_t seed = 1;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        if (a == "--seconds" && i + 1 < argc) seconds = atof(argv[++i]);
        else if (a == "--seed" && i + 1 < argc) seed = strtoull(argv[++i], nullptr, 10);
        else if (corpusDir.empty()) corpusDir = a;
        else only.push_back(a);
    }
    if (corpusDir.empty()) {
        printf("usage: parity_check CORPUS_DIR [--seconds S] [--seed N] [GROUP...]\n");
        return 2;
    }
    tmpDir = os::joinPath(os::tempDir(), "wvt_parity_" + std::to_string(os::processId()));
    std::filesystem::create_directories(tmpDir);
    logStream = tmpfile();
    if (!logStream) {
        printf("cannot make a temporary file\n");
        return 2;
    }
    LogConfig cfg;
    cfg.console = LogLevel::Debug;
    cfg.file = false;
    cfg.consoleStream = logStream;
    logInit(cfg);

    const std::string version = rust::get<std::string>(Op::Version);
    printf("parity_check: %s, seed %llu\n", version.c_str(), (unsigned long long)seed);
    int failed = version.rfind("wvt-rust ", 0) == 0 ? 0 : 1;
    for (const auto& [name, run] : groups) {
        if (!only.empty() && std::find(only.begin(), only.end(), name) == only.end()) continue;
        rng.seed(seed);
        group = name;
        compared = succeeded = different = 0;
        run();
        const bool ok = different == 0 && succeeded > 0;
        failed += !ok;
        printf("  [%s] %s: %ld comparisons (%ld of valid input), %ld different\n", ok ? " ok " : "FAIL", name.c_str(), compared, succeeded, different);
        fflush(stdout);
    }
    logShutdown();
    std::filesystem::remove_all(tmpDir);
    return failed ? 1 : 0;
}
