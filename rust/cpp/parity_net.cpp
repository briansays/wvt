// Compares the C++ network code with its Rust port on random inputs: messages of
// the wire format, addresses, trackers, frames, format files, and messages that
// they decode and encode. Everything must be the same, also the texts of the
// errors and warnings.
//
//   parity_net SOURCE_DIR [--seconds S] [--seed N] [GROUP...]
//
// Exit status is nonzero when anything differs.
#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <functional>
#include <iterator>
#include <map>
#include <random>
#include <string>
#include <utility>
#include <vector>

#include "common/os.h"
#include "net/stream_tcp.h"
#include "net/zmq_format.h"
#include "net/zmq_wire.h"
#include "wvt_rust.h"

namespace {
using Clock = std::chrono::steady_clock;
using rust::Op;
using Bytes = std::vector<uint8_t>;

std::mt19937_64 rng;
size_t below(size_t n) { return n ? (size_t)(rng() % n) : 0; }
bool chance(int percent) { return (int)below(100) < percent; }
double uniform(double a, double b) { return std::uniform_real_distribution<double>(a, b)(rng); }
template <class T>
const T& pick(const std::vector<T>& v) { return v[below(v.size())]; }
std::string word(std::initializer_list<const char*> v) { return v.begin()[below(v.size())]; }

std::string group, sourceDir;
double seconds = 1.5;
long compared = 0, different = 0, good = 0;

// A message shows bytes that are not UTF-8 as U+FFFD in Rust.
std::string shown(const std::string& s) { return rust::get<std::string>(Op::MessageText, s); }
std::string str(const Bytes& b) { return std::string(b.begin(), b.end()); }
std::string num(double v) {
    if (std::isnan(v)) return "nan";
    char s[64];
    snprintf(s, sizeof s, "%.17g", v);
    return s;
}
template <class T>
std::string n(T v) { return std::to_string(v); }
std::string hex(const uint8_t* p, size_t size) {
    static const char* digits = "0123456789abcdef";
    std::string s;
    for (size_t i = 0; i < size; ++i) {
        s += digits[p[i] >> 4];
        s += digits[p[i] & 15];
    }
    return s;
}
std::string hex(const std::string& s) { return hex((const uint8_t*)s.data(), s.size()); }

template <class... A>
void judge(const std::string& what, const std::string& cpp, Op op, const A&... args) {
    std::string rust, err;
    if (!rust::call(op, &rust, err, args...)) rust = "error from the bridge: " + err;
    ++compared;
    good += cpp.compare(0, 6, "error:") != 0;
    const std::string want = shown(cpp);
    if (want == rust || ++different > 5) return;
    size_t at = 0;
    while (at < want.size() && at < rust.size() && want[at] == rust[at]) ++at;
    const size_t from = at > 60 ? at - 60 : 0;
    printf("  [FAIL] %s\n    C++  \"%s\"\n    Rust \"%s\"\n%.900s\n", group.c_str(), want.substr(from, 300).c_str(),
           rust.substr(from, 300).c_str(), shown(what).c_str());
}

const char* shortName(SampleFormat f) {
    switch (f) {
        case SampleFormat::CF32: return "cf32";
        case SampleFormat::CF64: return "cf64";
        case SampleFormat::CI16: return "ci16";
        case SampleFormat::CI32: return "ci32";
        case SampleFormat::CI8: return "ci8";
        case SampleFormat::CU8: return "cu8";
        case SampleFormat::Count: break;
    }
    return "?";
}
std::string header(const StreamHeader& h) {
    return n((int)h.kind) + " " + shortName(h.fmt) + " " + n((int)h.flags) + " " + n(h.streamId) + " " + n(h.count) + " " +
           n(h.index) + " " + n(h.timeNs) + " " + num(h.fc) + " " + num(h.rate) + " " + num(h.gain);
}
std::string message(const StreamMessage& m) {
    return header(m.h) + " [" + hex(m.samples, m.sampleBytes) + "] '" + m.info.driver + "' '" + m.info.description + "'";
}

double anyNumber() {
    switch (below(12)) {
        case 0: return 0;
        case 1: return -1;
        case 2: return NAN;
        case 3: return INFINITY;
        case 4: return 1e10;
        case 5: return 1.0000001e12;
        case 6: return -1000;
        case 7: return uniform(-1100, 1100);
        case 8: return std::floor(uniform(0, 1e6)) + 0.5;
        default: return std::floor(uniform(1, 9e9));
    }
}
uint64_t anyWhole() { return chance(20) ? ~0ULL - below(3) : chance(30) ? below(5) : rng() >> below(64); }
// Changes some bytes, or the length.
void damage(Bytes& m) {
    for (size_t k = 1 + below(3); k--;) {
        switch (below(5)) {
            case 0:
                if (!m.empty()) m.resize(below(m.size()));
                break;
            case 1: m.push_back((uint8_t)rng()); break;
            case 2:
                if (!m.empty()) m[below(std::min<size_t>(m.size(), 64))] = (uint8_t)below(8);
                break;
            default:
                if (!m.empty()) m[below(m.size())] = (uint8_t)rng();
        }
    }
}
std::string anyText(size_t most) {
    std::string s;
    for (size_t k = below(most); k--;) s += word({"a", "Z", "\n", "\x7f", "\xc3\xa9", "\xe2\x82\xac", " ", "\"", "x"});
    return s;
}

// --------------------------------------------------------------------------
void checkMessages() {
    if (chance(40)) {
        StreamInfo i{anyText(chance(20) ? 1200 : 12), anyText(chance(20) ? 1200 : 40)};
        judge("info", hex(str(packStreamInfo(StreamHeader{}, i))), Op::NetInfo, i.driver, i.description);
        return;
    }
    StreamHeader h;
    h.fmt = pick<SampleFormat>({SampleFormat::CU8, SampleFormat::CI16, SampleFormat::CF32});
    h.flags = (uint8_t)rng();
    h.streamId = (uint32_t)rng();
    h.index = anyWhole();
    h.timeNs = anyWhole();
    h.rate = chance(70) ? uniform(1, 1e9) : anyNumber();
    h.fc = chance(70) ? uniform(0, 6e9) : anyNumber();
    h.gain = chance(70) ? uniform(-100, 100) : anyNumber();
    h.count = (uint32_t)below(8);
    Bytes m;
    if (chance(35)) {
        m = packStreamInfo(h, {anyText(9), anyText(30)});
    } else {
        m.resize(kStreamHeaderBytes);
        packStreamHeader(h, m.data());
        for (size_t k = h.count * (size_t)streamBytesPerSample(h.fmt); k--;) m.push_back((uint8_t)rng());
    }
    if (chance(40)) damage(m);
    StreamMessage r;
    std::string why, out;
    if (!parseStreamMessage(m.data(), m.size(), r, why)) {
        out = "error: " + why;
    } else {
        Bytes again(kStreamHeaderBytes);
        if (r.h.kind == StreamKind::Info) again = packStreamInfo(r.h, r.info);
        else packStreamHeader(r.h, again.data());
        out = message(r) + "\n" + hex(again.data(), again.size());
    }
    judge(hex(m.data(), m.size()), out, Op::NetMessage, str(m));
}

std::string anyAddress() {
    std::string s;
    if (chance(10)) s += " ";
    if (chance(25)) s += word({"udp://", "tcp://", "udp:/", "ipc://", "UDP://"});
    if (chance(15)) s += word({"en0;", ";", "e n;", "192.168.1.2;", "a_b-c.d;", "eth0;eth1;", "caf\xc3\xa9;"});
    s += word({"127.0.0.1", "10.0.0.5", "0.0.0.0", "239.1.2.3", "224.0.0.1", "255.255.255.255", "240.1.1.1", "010.001.002.003",
               "1.2.3", "1.2.3.4.5", "256.1.1.1", "1..2.3", "*", "", "localhost", "sdr-host.local", "[::1]", "[]", "[::1", "::1",
               "[fe80::1%en0]", "a b", "h/x", "0000001.2.3.4", "[*]", "[a;b]"});
    if (chance(75)) s += word({":5600", ":", ":0", ":65535", ":65536", ":abc", ":00080", ":000080", ":5600:1", ":+5", ":0x50", ": 5",
                               "x", ":99999999999999999999", ":089"});
    if (chance(10)) s += word({" ", "\t", "\r", "\n"});
    if (chance(8) && !s.empty()) s[below(s.size())] = (char)(32 + below(95));
    return s;
}
void checkAddresses() {
    const std::string s = anyAddress();
    std::string err, out;
    StreamAddress u;
    out += parseStreamAddress(s, u, err) ? u.text() + " " + n((int)u.multicast) : "error: " + err;
    for (bool listen : {false, true}) {
        TcpEndpoint e;
        err.clear();
        out += "\n";
        out += parseTcpEndpoint(s, listen, e, err) ? e.text() + (listen ? " " + n((int)e.any()) : "") : "error: " + err;
    }
    err.clear();
    out += checkBuiltinAddress(s, err) ? "\nok" : "\nerror: " + err;
    out += "\n" + defaultPublishAddress(s);
    judge("'" + s + "'", out, Op::NetAddress, s);
}

struct Step {
    uint64_t index;
    uint32_t id, count;
};
}  // namespace
namespace wire {
template <class A>
void fields(A& a, ::Step& s) { a.all(s.index, s.id, s.count); }
}  // namespace wire
namespace {

void checkTrackers() {
    const int bits = pick<int>({7, 8, 15, 16, 31, 32, 63, 64});
    StreamTracker t;
    MessageCounter c(bits);
    std::vector<Step> steps;
    std::string out;
    uint64_t at = anyWhole();
    uint32_t id = 1;
    for (size_t k = below(30); k--;) {
        const auto count = (uint32_t)below(3);
        if (chance(5)) ++id;
        steps.push_back({at, id, count});
        StreamHeader h;
        h.index = at;
        h.streamId = id;
        h.count = count;
        const auto r = t.next(h);
        const auto m = c.next(at);
        out += n((int)r.event) + " " + n(r.event == StreamTracker::Event::Lost ? r.lost : 0) + " " + n(t.expected()) + " " +
               n((int)m.event) + " " + n(m.lost) + "\n";
        at += chance(60) ? std::max<uint32_t>(count, 1) : chance(50) ? below(3000000) : (uint64_t)0 - below(3000);
    }
    judge(n(bits) + " bits", out, Op::NetTracker, bits, steps);
}

void checkFrames() {
    Bytes b(kStreamTcpHelloBytes);
    packStreamHello(b.data());
    for (size_t k = below(4); k--;) {
        const auto len = (uint32_t)(chance(90) ? 1 + below(20) : pick<size_t>({0, kStreamTcpMaxMessage, kStreamTcpMaxMessage + 1, 0xffffffff}));
        for (int i = 0; i < 4; ++i) b.push_back((uint8_t)(len >> (8 * i)));
        for (size_t i = std::min<size_t>(len, 20); i--;) b.push_back((uint8_t)rng());
    }
    if (chance(20)) damage(b);
    const size_t cut = below(b.size() + 1);
    const std::string first = str(b).substr(0, cut), rest = str(b).substr(cut);
    StreamFrameReader r;
    std::string out, why;
    Bytes m;
    for (const std::string& p : {first, rest}) {
        r.feed((const uint8_t*)p.data(), p.size());
        int rc;
        while ((rc = r.next(m, why)) == 1) out += hex(m.data(), m.size()) + "\n";
        if (rc < 0) {
            judge(hex(str(b)), out + "error: " + why, Op::NetFrames, first, rest);
            return;
        }
    }
    judge(hex(str(b)), out + "hello " + n((int)r.gotHello()), Op::NetFrames, first, rest);
}

// --------------------------------------------------------------------------
// Format files: from the parts of the language, mostly right, some with mistakes.
std::string anyCase(std::string s) {
    if (chance(5) && !s.empty()) s[0] = (char)std::toupper((unsigned char)s[0]);
    return s;
}
std::string whole() {
    if (chance(12))
        return word({"0", "010", "0x10", "09", "-1", "+1", "0x", "1e3", "", "99999999999999999999", "18446744073709551615", "-128",
                     "-129", "255", "256", "65535", "65536",
#ifndef __GLIBC__
                     "0b1",  // strtol of glibc 2.38 takes it, others and Rust do not
#endif
                     "-0", "--1", "1 2"});
    return n(below(100));
}
std::string real() {
    return word({"1e6", "2.4e6", "433.92e6", "0", "1", "-1", "0.5", "1e3", "2", "nan", "inf", "1e999", "1e-999", "0x10", "2.4M", "",
                 "1e10", "1.1e10", "-20", "1e-3", ".5", "5.", "1e-310"});
}
std::string scale() { return chance(25) ? word({" * ", "*", " *"}) + real() : ""; }
std::string numberType() {
    return anyCase(word({"u8", "i8", "u16le", "u16be", "i16le", "i16be", "u32le", "u32be", "i32le", "i32be", "u64le", "u64be", "i64le",
                         "i64be", "f32le", "f32be", "f64le", "f64be"}));
}
std::string badOr(const std::string& s, std::initializer_list<const char*> bad, int percent = 6) {
    return chance(percent) ? word(bad) : s;
}
std::string quotedText() { return word({"\"A\"", "\"ABCD\"", "\"\"", "\"rx1\"", "\"a@b\"", "\"a == b\"", "\"x", "\"\xc3\xa9\"", "\"#;\""}); }

// Each line ends with "\n"; the offsets of the header follow on, so that most files are good.
std::string binaryKeys() {
    std::string s;
    size_t at = 0;
    for (const char* key : {"fc", "rate", "gain", "time_ns", "index", "seq", "count"}) {
        const bool counter = !strcmp(key, "index") || !strcmp(key, "seq") || !strcmp(key, "count");
        if (!chance(counter ? 30 : 45)) continue;
        std::string t = numberType();
        if (counter && chance(95)) t = word({"u8", "u16le", "u32be", "u64le", "i16be", "i32le", "i64be"});
        s += std::string(key) + " = " + badOr(t, {"u24le", "u16", "u8le", "", "f32", "u32bebe", "u8be"}, 3) + badOr(" @ ", {"@", " ", " @@ "}, 3) +
             badOr(n(at), {"-1", "0x4", "65536", "a", ""}, 3) + (counter && chance(95) ? "" : scale()) + "\n";
        at += 8;
    }
    for (size_t k = below(3); k--;) {
        s += "match." + badOr(word({"a", "b", "magic", "type"}), {"", "x y", "A"}) + " = ";
        if (chance(40)) s += quotedText() + " @ " + n(at);
        else s += numberType() + " @ " + n(at) + badOr(" == ", {" = ", "==", " "}) + (chance(20) ? real() : whole());
        s += "\n";
        at += chance(90) ? 8 : 0;
    }
    return "[header]\nbytes = " + badOr(n(at), {"0", "7", "65537", "1048576"}) + "\n" + s;
}

const std::vector<std::string> kProtoTypes = {"double", "float", "int32", "int64", "uint32", "uint64", "sint32", "sint64", "fixed32",
                                              "fixed64", "sfixed32", "sfixed64", "bool", "enum", "bytes", "string"};
std::string protoPath(int& next) {
    if (chance(8)) return word({"0", "1..2", "1.", "536870911", "536870912", "1.2.3.4.5.6.7.8.9.10.11.12.13.14.15.16.17", "x", "3.x", "_a", "01",
                                "12345678901", "1", "2"});
    if (chance(35)) return n(20 + below(2)) + "." + n(next++);
    return n(next++);
}
std::string protoKeys() {
    int next = 1;
    std::string s;
    for (const char* key : {"fc", "rate", "gain", "time_ns"})
        if (chance(45))
            s += std::string(key) + " = " + badOr(kProtoTypes[below(chance(95) ? 12 : 16)], {"", "Double", "int", "x y"}) + " " + protoPath(next) +
                 scale() + "\n";
    if (chance(50))
        s += word({"index", "seq"}) + " = " + word({"uint32", "int64", "uint64", "sint32", "fixed64", "sfixed32", "uint32", "double", "bool"}) +
             " " + protoPath(next) + (chance(3) ? " * 2" : "") + "\n";
    auto element = [&] {
        return (chance(30) ? word({"packed ", "unpacked ", "Unpacked "}) : "") +
               word({"float", "double", "sint32", "int32", "int64", "sint64", "sfixed32", "sfixed64", "uint32", "fixed32", "string"}) + " ";
    };
    if (chance(60)) {
        s += "samples = " + (chance(25) ? (chance(5) ? "packed " : "") + std::string("bytes ") : element()) + protoPath(next) + "\n";
    } else {
        const std::string e = element();
        s += "i = " + e + protoPath(next) + "\nq = " + (chance(95) ? e : element()) + protoPath(next) + "\n";
    }
    for (size_t k = below(3); k--;) {
        s += "match." + badOr(word({"a", "b", "kind"}), {"", "A"}) + " = ";
        const std::string t = pick(kProtoTypes);
        if (chance(25)) s += word({"present ", "Present ", "present x "}).substr(0, 8) + (chance(50) ? n(20) : protoPath(next));
        else s += t + " " + protoPath(next) + badOr(" == ", {" = ", " "}) +
                  (t == "bytes" || t == "string" ? quotedText() : t == "bool" && chance(60) ? word({"true", "false", "1", "0", "2"})
                   : chance(25)                  ? real()
                                                 : (chance(30) ? "-" : "") + whole());
        s += "\n";
    }
    if (chance(4)) s += "count = uint32 9\n";
    return "[protobuf]\n" + s;
}
// With the names of a .proto file.
std::string namedKeys() {
    std::string s = "[protobuf]\nproto = " + badOr("flat.proto", {"missing.proto", ""}, 3) + "\nmessage = " +
                    badOr(word({"Flat", "p.v.Flat"}), {"Nope", "", "Meta", "v.Flat", "p.v.Meta"}) + "\n";
    const auto name = [&] {
        return word({"kind", "i", "q", "rate", "index", "meta", "tags", "level", "old_iq", "meta.name", "meta.fc_khz", "rate.x", "meta.kind",
                     "4", "6.2", "meta.2", "data", "", ".", "rate.", "tags.key", "99", "ok", "both", "both.a"});
    };
    const auto type = [&] { return chance(15) ? pick(kProtoTypes) + " " : ""; };
    s += "rate = " + type() + badOr("rate", {"level", "4", "x"}, 20) + "\n";
    for (const char* key : {"fc", "gain", "time_ns", "index", "seq"})
        if (chance(20)) s += std::string(key) + " = " + type() + (chance(50) ? name() : word({"meta.fc_khz", "level", "index"})) + "\n";
    if (chance(50)) s += "samples = " + (chance(20) ? word({"packed ", "unpacked "}) : "") + type() + word({"old_iq", "data", "i", "9", "both.a"}) + "\n";
    else s += "i = " + badOr("i", {"q", "2", "meta"}) + "\nq = " + badOr("q", {"3", "i"}) + "\n";
    if (chance(50)) s += "match.k = " + type() + word({"kind", "1", "meta.kind"}) + " == " + word({"DATA", "STATUS", "3", "DAT", "_x", "-1", "Data"}) + "\n";
    if (chance(30)) s += "match.p = present " + name() + "\n";
    if (chance(30)) s += "match.n = " + type() + name() + " == " + quotedText() + "\n";
    return s;
}
std::string anyFormat(bool named = false) {
    const bool proto = named || chance(50);
    std::vector<std::string> sections;
    std::string s = "[format]\n";
    if (chance(40)) s += "name = " + word({"A", "\"A # B\"  # c", "x ; y", "\"\"", "caf\xc3\xa9", "\xff\xfe"}) + "\n";
    if (chance(20)) s += "description = " + word({"text", "\"", "a = b"}) + "\n";
    if (proto || chance(20)) s += "encoding = " + badOr(anyCase(proto ? "protobuf" : "binary"), {"json", "protobuf"}, 2) + "\n";
    sections.push_back(s);
    s = "[socket]\n";
    const std::string type = word({"dish", "sub", "pull", "sub", "pull"});
    if (chance(98)) s += "type = " + badOr(anyCase(type), {"router", ""}, 2) + "\n";
    if (chance(20)) s += "transport = " + badOr(type == "dish" ? "udp" : "tcp", {"udp", "tcp", "ipc"}) + "\n";
    if (chance(30)) s += "mode = " + badOr(type == "dish" ? "bind" : word({"bind", "connect"}), {"connect", "x"}, 4) + "\n";
    if (chance(40)) s += "address = " + word({"127.0.0.1:5555", "*:5555", "239.1.2.3", "host.local:6000", "x"}) + "\n";
    if (chance(20)) s += "topic = " + word({"iq", "", "\"a b\"", "\xff"}) + "\n";
    if (chance(10)) s += "group = " + word({"wvt", "g", ""}) + "\n";
    if (chance(20)) s += "frames = " + word({"last", "1", "2", "3", "16", "17", "0", "LAST", "x"}) + "\n";
    if (chance(15)) s += "max_bytes = " + word({"64", "63", "4096", "0x1000", "67108864", "67108865", "8064"}) + "\n";
    sections.push_back(s);
    if (chance(proto ? 60 : 97)) {
        s = "[samples]\n";
        if (chance(96)) s += "format = " + badOr(anyCase(proto ? word({"ci16", "cu8", "ci8", "ci32", "ci16"}) : word({"cu8", "ci8", "ci16", "ci32", "cf32", "cf64"})), {"ci12", "cf64"}, 5) + "\n";
        if (chance(30)) s += "endian = " + badOr(word({"little", "big"}), {"x"}, 3) + "\n";
        if (chance(30)) s += "order = " + badOr(word({"iq", "qi"}), {"IQ", "q"}) + "\n";
        sections.push_back(s);
    }
    if (chance(85)) {
        s = "[stream]\n";
        if (chance(95)) s += "rate = " + badOr("1e6", {"0", "2.4M", "1.1e10", "nan", ""}, 4) + "\n";
        if (chance(30)) s += "fc = " + (chance(80) ? "100e6" : real()) + "\n";
        if (chance(30)) s += "gain = " + (chance(80) ? "-3" : real()) + "\n";
        sections.push_back(s);
    }
    if (proto && !chance(2)) sections.push_back(named ? namedKeys() : protoKeys());
    else if (chance(85)) sections.push_back(binaryKeys());
    if (chance(3)) sections.push_back(word({"[extra]\nx = 1\nx = 2\n", "[header]\nbytes = 1\n", "[protobuf]\nfc = double 3\n", "[bad\n", "x\n",
                                            "[format]\nnam = x\n", "[socket]\naddres = y\nzzzzz = 1\n", "[samples]\nformt = 1\n"}));
    if (chance(20)) std::shuffle(sections.begin(), sections.end(), rng);
    s.clear();
    for (const std::string& x : sections) s += x + (chance(20) ? word({"\n", "# c\n", " ; c\n", "  \t\n"}) : "");
    if (chance(5)) {  // Windows line ends
        std::string w;
        for (char c : s) w += c == '\n' ? std::string("\r\n") : std::string(1, c);
        s = w;
    }
    for (size_t k = chance(12) ? 1 + below(3) : 0; k--;) {
        const size_t at = below(s.size());
        if (chance(40)) s.erase(at, 1 + below(3));
        else if (chance(50)) s.insert(at, word({"#", "=", " ", "\"", "[", "]", "1", ".", "@", "*", "\n", "\x0b", "-", "x"}));
        else s[at] = (char)(1 + below(255));
    }
    return s;
}

std::string pathText(const std::vector<uint32_t>& p) {
    std::string s;
    for (uint32_t x : p) s += (s.empty() ? "" : ".") + n(x);
    return s;
}
std::string layout(const StreamFormat& f) {
    if (f.builtin) return "wvt";
    std::string s;
    if (f.encoding == FormatEncoding::Binary) {
        s = "binary " + n(f.headerBytes);
        for (const FormatMatch& m : f.matches) s += " match." + m.name + "@" + n(m.offset) + "=" + hex(m.bytes);
        const std::pair<const char*, const FormatField*> all[] = {{"fc", &f.fc},       {"rate", &f.rate},   {"gain", &f.gain}, {"time_ns", &f.timeNs},
                                                                  {"index", &f.index}, {"seq", &f.seq},     {"count", &f.count}};
        for (const auto& [name, x] : all)
            if (x->set) s += std::string(" ") + name + "=" + fieldTypeName(x->type, x->bigEndian) + "@" + n(x->offset) + "*" + num(x->scale);
        return s;
    }
    const ProtoLayout& p = f.proto;
    s = "protobuf";
    if (!p.schemaFile.empty()) s += " " + p.schemaFile + " " + p.schemaMessage;
    for (const ProtoMatch& m : p.matches) {
        s += " match." + m.name + "@" + pathText(m.path) + "=";
        if (m.kind == ProtoMatch::Kind::Present) s += "present";
        else s += std::string(protoTypeName(m.type)) + " " + (m.kind == ProtoMatch::Kind::Text ? hex(m.text) : n(m.raw));
    }
    const std::pair<const char*, const ProtoField*> all[] = {{"fc", &p.fc},   {"rate", &p.rate},       {"gain", &p.gain}, {"time_ns", &p.timeNs}, {"index", &p.index},
                                                             {"seq", &p.seq}, {"samples", &p.samples}, {"i", &p.i},       {"q", &p.q}};
    for (const auto& [name, x] : all)
        if (x->set)
            s += std::string(" ") + name + "=" + protoTypeName(x->type) + " " + pathText(x->path) + " '" + x->name + "'*" + num(x->scale) + " " +
                 n((int)x->packed);
    return s;
}
std::string describe(const StreamFormat& f) {
    std::string err;
    const bool can = checkPublishFormat(f, err);
    const bool seq = f.encoding == FormatEncoding::Protobuf ? f.proto.seq.set : f.seq.set;
    return "'" + f.name + "' '" + f.description + "' " +
           (f.socket == FormatSocket::Dish ? "dish" : f.socket == FormatSocket::Sub ? "sub" : "pull") + " " + n((int)f.tcp) + n((int)f.bind) +
           n((int)f.bigEndian) + n((int)f.swapIQ) + " '" + f.address + "' '" + f.topic + "' '" + f.group + "' " + n(f.frame) + " " +
           n(f.maxBytes) + " " + shortName(f.sampleFmt) + " " + num(f.fixedRate) + " " + num(f.fixedFc) + " " + num(f.fixedGain) + "\n" +
           layout(f) + "\n" + streamFormatSummary(f) + "\nseq " + n(seq ? streamSeqBits(f) : 0) + " rate " +
           n((int)(f.builtin || streamRateInMessage(f))) + "\n" +
           (!can ? err : f.builtin ? "" : n(publishMaxSamples(f)) + " " + n(publishMaxBytes(f)));
}
// A format as main has it: from a file `test.ini` in `dir`.
bool load(const std::string& text, const std::string& dir, StreamFormat& f, std::vector<std::string>& w, std::string& err) {
    f = StreamFormat{};
    f.id = "test";
    f.path = os::joinPath(dir, "test.ini");
    return parseStreamFormat(text, "test.ini", f, w, err);
}
std::string entry(const StreamFormat& f, const std::string& err, const std::vector<std::string>& w) {
    std::string s = (err.empty() ? describe(f) : "error: " + err) + "\nwarnings:\n";
    for (size_t i = 0; i < w.size(); ++i) s += (i ? "\n" : "") + w[i];
    return s;
}

std::string tmpDir;
std::vector<std::string> examples;  // the text of the files in config/
void checkFormats() {
    std::string text = chance(8) ? pick(examples) : anyFormat(chance(25));
    if (chance(3)) text = std::string((size_t)below(40), '\0') + text;
    StreamFormat f;
    std::vector<std::string> w;
    std::string err;
    load(text, tmpDir, f, w, err);
    judge(text, entry(f, err, w), Op::NetFormat, std::string("test.ini"), text, tmpDir);
}

// A good format for the other groups; "wvt" is the built-in one.
struct Format {
    std::string id, text;
    StreamFormat f;
};
Format goodFormat() {
    while (true) {
        Format x{"test.ini", chance(10) ? pick(examples) : anyFormat(), {}};
        std::vector<std::string> w;
        std::string err;
        if (chance(15)) return {"wvt", "", builtinStreamFormat()};
        if (load(x.text, "", x.f, w, err)) return x;
    }
}
std::string target(bool ok, const FormatEndpoint& e, const std::string& err) {
    return ok ? n((int)e.wvtTcp) + " " + e.endpoint + " " + e.text + " " + n(e.port) : "error: " + err;
}
void checkTargets() {
    const Format x = goodFormat();
    const std::string a = chance(20) ? "" : anyAddress();
    if (chance(40)) {
        const Format y = chance(60) ? x : goodFormat();
        const std::string b = chance(50) ? a : anyAddress();
        judge(x.text + y.text + a + " " + b, n((int)publishReachesSubscriber(x.f, a, y.f, b)), Op::NetLoop, x.id, x.text, a, y.id, y.text, b);
        return;
    }
    FormatEndpoint e;
    std::string err;
    const bool sub = formatEndpoint(x.f, a, e, err);
    std::string out = target(sub, e, err);
    err.clear();
    const bool pub = publishEndpoint(x.f, a, e, err);
    out += "\n" + target(pub, e, err);
    judge(x.text + "'" + a + "'", out, Op::NetTarget, x.id, x.text, a);
}

// Values that fit in most formats, and samples of the ring.
struct Data {
    StreamHeader h;
    uint64_t seq;
    SampleFormat native;
    Bytes samples;
};
Data anyData() {
    Data d;
    d.native = pick<SampleFormat>({SampleFormat::CU8, SampleFormat::CI16, SampleFormat::CF32});
    d.h.fc = chance(80) ? (double)below(200) : chance(80) ? 433.92e6 : anyNumber();
    d.h.rate = chance(80) ? 1 + (double)below(120) : chance(80) ? 2.4e6 : anyNumber();
    d.h.gain = chance(80) ? (double)below(60) : anyNumber();
    d.h.timeNs = chance(50) ? below(120) : anyWhole();
    d.h.index = anyWhole();
    d.seq = anyWhole();
    const size_t count = chance(3) ? 3000 : below(9);
    for (size_t k = 0; k < 2 * count; ++k) {
        if (d.native == SampleFormat::CF32) {
            const float v = chance(3) ? (float)anyNumber() : (float)uniform(-1.1, 1.1);
            for (size_t i = 0; i < 4; ++i) d.samples.push_back(((const uint8_t*)&v)[i]);
        } else {
            for (int i = formatBytesPerSample(d.native) / 2; i--;) d.samples.push_back((uint8_t)rng());
        }
    }
    return d;
}
size_t countOf(const Data& d) { return d.samples.size() / (size_t)formatBytesPerSample(d.native); }
void checkDecode() {
    const Format x = goodFormat();
    std::vector<std::string> messages;
    std::string out, what = x.text;
    for (int k = 0; k < 6; ++k) {
        const Data d = anyData();
        Bytes m;
        std::string why;
        if (x.f.builtin || !encodeStreamMessage(x.f, d.h, d.seq, d.native, d.samples.data(), countOf(d), m, why)) {
            m.clear();
            for (size_t i = below(40); i--;) m.push_back((uint8_t)(chance(50) ? below(24) : rng()));
        }
        if (chance(35)) damage(m);
        messages.push_back(str(m));
        what += "\n" + hex(m.data(), std::min<size_t>(m.size(), 200));
        StreamMessage r;
        FormatExtra extra;
        Bytes scratch;
        why.clear();
        if (!decodeStreamMessage(x.f, m.data(), m.size(), r, extra, scratch, why)) out += "error: " + why + "\n";
        else out += message(r) + (extra.hasSeq ? " seq " + n(extra.seq) : "") + " " + n((int)extra.hasIndex) + "\n";
    }
    judge(what, out, Op::NetDecode, x.id, x.text, messages);
}
void checkEncode() {
    const Format x = goodFormat();
    if (x.f.builtin) return;
    const Data d = anyData();
    Bytes m;
    std::string why;
    const bool ok = encodeStreamMessage(x.f, d.h, d.seq, d.native, d.samples.data(), countOf(d), m, why);
    judge(x.text + header(d.h), ok ? hex(m.data(), m.size()) : "error: " + why, Op::NetEncode, x.id, x.text, str(d.samples), d.native, d.h.fc,
          d.h.rate, d.h.gain, d.h.timeNs, d.h.index, d.seq);
}

std::string scanText(const std::string& dir) {
    std::string s;
    for (const StreamFormatEntry& e : scanStreamFormats(dir))
        s += e.format.id + " '" + e.format.name + "' " + e.format.path + "\n" + entry(e.format, e.error, e.warnings) + "\n";
    return s;
}
}  // namespace

int main(int argc, char** argv) {
    const std::vector<std::pair<std::string, std::function<void()>>> groups = {
        {"message", checkMessages}, {"address", checkAddresses}, {"tracker", checkTrackers}, {"frames", checkFrames}, {"format", checkFormats},
        {"target", checkTargets},   {"decode", checkDecode},     {"encode", checkEncode}};
    std::vector<std::string> chosen;
    uint64_t seed = 1;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        if (a == "--seconds" && i + 1 < argc) seconds = atof(argv[++i]);
        else if (a == "--seed" && i + 1 < argc) seed = strtoull(argv[++i], nullptr, 10);
        else if (sourceDir.empty()) sourceDir = a;
        else chosen.push_back(a);
    }
    tmpDir = os::joinPath(os::tempDir(), "wvt_parity_net_" + std::to_string(os::processId()));
    os::makeDir(tmpDir);
    const std::string proto = os::joinPath(tmpDir, "flat.proto");
    std::ofstream(proto) << "syntax = \"proto3\";\npackage p.v;\n"
                            "enum Kind { KIND_UNKNOWN = 0; DATA = 3; STATUS = 4; }\n"
                            "message Meta { string name = 1; uint32 fc_khz = 2; Kind kind = 3; }\n"
                            "message Flat {\n  Kind kind = 1; repeated sint32 i = 2; repeated sint32 q = 3; double rate = 4; int64 index = 5;\n"
                            "  Meta meta = 6; map<string, int32> tags = 7; float level = 8;\n"
                            "  repeated float old_iq = 9 [packed = false]; bytes data = 30; bool ok = 11; Both both = 10;\n"
                            "  fixed64 a1 = 12; fixed32 a2 = 13; sfixed64 a3 = 14;\n}\n"
                            "message Both { repeated double a = 1; }\n";
    for (const char* f : {"zmq_example_header", "zmq_gnuradio_sub_cf32", "zmq_protobuf_iq", "zmq_raw_pull_ci16", "zmq_wvt_ci16"}) {
        std::ifstream in(os::joinPath(sourceDir, std::string("config/") + f + ".ini"), std::ios::binary);
        examples.emplace_back(std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>());
    }
    if (std::any_of(examples.begin(), examples.end(), [](const std::string& s) { return s.empty(); })) {
        printf("no format files in %s/config\n", sourceDir.c_str());
        return 1;
    }
    bool failed = false, known = true;
    for (const std::string& c : chosen)
        known = known && std::any_of(groups.begin(), groups.end(), [&](const auto& g) { return g.first == c; });
    for (const auto& [name, run] : groups) {
        if (!chosen.empty() && std::find(chosen.begin(), chosen.end(), name) == chosen.end()) continue;
        group = name;
        compared = different = good = 0;
        rng.seed(seed);
        if (name == "format") {
            const std::string dir = os::joinPath(sourceDir, "config");
            judge("the formats in config/", scanText(dir), Op::NetScan, dir);
        }
        for (const auto start = Clock::now(); std::chrono::duration<double>(Clock::now() - start).count() < seconds;) run();
        printf("%-8s %8ld compared, %ld different (%ld without an error)\n", name.c_str(), compared, different, good);
        failed = failed || different || !compared;
    }
    os::removeFile(proto);
    os::removeDir(tmpDir);
    if (!known) printf("unknown group\n");
    return failed || !known;
}
