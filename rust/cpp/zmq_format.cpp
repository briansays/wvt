// net/zmq_format.h with the Rust module (wvt_net::format). It also reads the .proto files,
// so wvt needs no libprotobuf.
#include "net/zmq_format.h"

#include <mutex>

#include "wvt_rust_net.h"

using rust::Op;

namespace {
// The format of the last message of this thread, ready for use. A format is a plain struct
// that its owner can change, so its message is the key.
class OpenFormat {
public:
    OpenFormat() = default;
    OpenFormat(const OpenFormat&) = delete;
    OpenFormat& operator=(const OpenFormat&) = delete;
    ~OpenFormat() { wvt_rust_format_close(f_); }
    void* of(const StreamFormat& f) {
        enc_.b.clear();
        enc_.all(f);
        if (f_ && enc_.b == key_) return f_;
        wvt_rust_format_close(f_);
        f_ = wvt_rust_format_open((const uint8_t*)enc_.b.data(), enc_.b.size());
        if (!f_) {
            fprintf(stderr, "wvt: internal error: a stream format that is not complete\n");
            abort();
        }
        key_ = enc_.b;
        return f_;
    }

private:
    wire::Enc enc_;
    std::string key_;
    void* f_ = nullptr;
};
thread_local OpenFormat tOpen;

struct Names {
    std::vector<std::string> little, big;
    std::vector<int> bits;
    std::vector<std::string> proto;
};
const Names& names() {
    static const Names n = [] {
        Names x;
        std::string answer;
        rust::callRaw(Op::NetNames, "", answer);
        wire::Dec(answer).all(x.little, x.big, x.bits, x.proto);
        return x;
    }();
    return n;
}

struct Numbers {
    size_t samples = 0, bytes = 0;
    int bits = 0;
};
struct Target {
    FormatEndpoint e;
    bool isUdp = false;
};
}  // namespace

namespace wire {
template <class A>
void fields(A& a, Numbers& n) { a.all(n.samples, n.bytes, n.bits); }
template <class A>
void fields(A& a, Target& t) { a.all(t.e.endpoint, t.e.text, t.e.port, t.isUdp, t.e.udp, t.e.wvtTcp, t.e.tcp); }
}  // namespace wire

StreamFormat builtinStreamFormat() { return rust::get<StreamFormat>(Op::FormatBuiltin); }

namespace {
bool give(StreamFormatEntry& e, StreamFormat& f, std::vector<std::string>& warnings, std::string& err) {
    f = std::move(e.format);
    warnings.insert(warnings.end(), e.warnings.begin(), e.warnings.end());
    if (!e.error.empty()) err = e.error;
    return e.error.empty();
}
}  // namespace

bool parseStreamFormat(const std::string& text, const std::string& name, StreamFormat& f,
                       std::vector<std::string>& warnings, std::string& err) {
    // Rust takes the id and the name from the file name, C++ from the caller.
    const std::string id = f.id, path = f.path;
    auto e = rust::get<StreamFormatEntry>(Op::FormatParse, text, path.empty() ? name : path);
    if (e.format.name == e.format.id) e.format.name = id.empty() ? name : id;
    e.format.id = id;
    e.format.path = path;
    return give(e, f, warnings, err);
}
bool loadStreamFormat(const std::string& path, StreamFormat& f, std::vector<std::string>& warnings, std::string& err) {
    auto e = rust::get<StreamFormatEntry>(Op::FormatLoad, path);
    return give(e, f, warnings, err);
}
std::vector<StreamFormatEntry> scanStreamFormats(const std::string& dir) {
    return rust::get<std::vector<StreamFormatEntry>>(Op::FormatScan, dir);
}

static std::string lower(std::string s) {
    for (char& c : s)
        if (c >= 'A' && c <= 'Z') c = (char)(c - 'A' + 'a');
    return s;
}
const StreamFormatEntry* findStreamFormat(const std::vector<StreamFormatEntry>& list, const std::string& id) {
    const std::string l = lower(id);
    for (const StreamFormatEntry& e : list)
        if (lower(e.format.id) == l) return &e;
    return nullptr;
}
bool isBuiltinFormatId(const std::string& id) { return id.empty() || lower(id) == "wvt"; }

SampleFormat streamRingFormat(const StreamFormat& f) {
    if (f.builtin) return SampleFormat::CI16;  // not used: the header gives it
    return streamBytesPerSample(f.sampleFmt) ? f.sampleFmt : SampleFormat::CF32;
}

bool decodeStreamMessage(const StreamFormat& f, const uint8_t* p, size_t n, StreamMessage& m, FormatExtra& extra,
                         std::vector<uint8_t>& scratch, std::string& why) {
    extra = FormatExtra{};
    if (f.builtin) return extra.hasIndex = parseStreamMessage(p, n, m, why);
    WvtStreamMessage r;
    WvtBuf e;
    if (!wvt_rust_format_decode(tOpen.of(f), p, n, &r, &e)) {
        m = StreamMessage{};
        why = rust::take(e);
        return false;
    }
    rust::message(r, m);
    if (r.converted) {
        // The caller keeps them longer than the open format does.
        scratch.assign(r.samples, r.samples + r.sampleBytes);
        m.samples = scratch.data();
    }
    extra = {r.hasIndex, r.hasSeq, r.seq};
    return true;
}
bool encodeStreamMessage(const StreamFormat& f, const StreamHeader& h, uint64_t seq, SampleFormat native,
                         const uint8_t* samples, size_t count, std::vector<uint8_t>& out, std::string& why) {
    const WvtStreamHeader r = rust::header(h);
    WvtBytes b;
    WvtBuf e;
    if (!wvt_rust_format_encode(tOpen.of(f), &r, seq, (int32_t)native, samples, count * (size_t)formatBytesPerSample(native),
                                &b, &e)) {
        why = rust::take(e);
        return false;
    }
    out.assign(b.data, b.data + b.len);
    return true;
}

const char* fieldTypeName(FieldType t, bool bigEndian) {
    const auto& n = bigEndian ? names().big : names().little;
    return (size_t)t < n.size() ? n[(size_t)t].c_str() : "?";
}
const char* protoTypeName(ProtoType t) {
    const auto& n = names().proto;
    return (size_t)t < n.size() ? n[(size_t)t].c_str() : "?";
}
int fieldTypeBits(FieldType t) { return names().bits.at((size_t)t); }

// The folder is wvt's: main sets it.
static std::mutex gDirMutex;
static std::string gDir;  // guarded by gDirMutex
void setStreamFormatDir(const std::string& dir) {
    std::lock_guard<std::mutex> lk(gDirMutex);
    gDir = dir;
}
std::string streamFormatDir() {
    std::lock_guard<std::mutex> lk(gDirMutex);
    return gDir;
}

std::string streamFormatSummary(const StreamFormat& f) { return rust::get<std::string>(Op::FormatSummary, f); }
bool resolveStreamFormat(const std::string& id, StreamFormat& f, std::string& err) {
    return rust::call(Op::FormatResolve, &f, err, streamFormatDir(), id);
}

static bool endpoint(const StreamFormat& f, const std::string& typed, bool publish, FormatEndpoint& out, std::string& err) {
    out = FormatEndpoint{};
    Target t;
    if (!rust::call(Op::FormatEndpointOf, &t, err, f, typed, publish)) return false;
    if (!t.isUdp) t.e.udp = StreamAddress{};
    out = std::move(t.e);
    return true;
}
bool formatEndpoint(const StreamFormat& f, const std::string& typed, FormatEndpoint& out, std::string& err) {
    return endpoint(f, typed, false, out, err);
}
bool publishEndpoint(const StreamFormat& f, const std::string& typed, FormatEndpoint& out, std::string& err) {
    return endpoint(f, typed, true, out, err);
}
bool publishReachesSubscriber(const StreamFormat& rx, const std::string& rxAddress, const StreamFormat& tx,
                              const std::string& txAddress) {
    return rust::get<bool>(Op::FormatReaches, rx, rxAddress, tx, txAddress);
}

bool checkPublishFormat(const StreamFormat& f, std::string& err) {
    return rust::call(Op::FormatCheckPublish, (int*)nullptr, err, f);
}
size_t publishMaxSamples(const StreamFormat& f) { return rust::get<Numbers>(Op::FormatNumbers, f).samples; }
size_t publishMaxBytes(const StreamFormat& f) { return rust::get<Numbers>(Op::FormatNumbers, f).bytes; }
int streamSeqBits(const StreamFormat& f) { return rust::get<Numbers>(Op::FormatNumbers, f).bits; }
bool streamRateInMessage(const StreamFormat& f) {
    return f.encoding == FormatEncoding::Protobuf ? f.proto.rate.set : f.rate.set;
}

MessageCounter::MessageCounter(int bits) : mask_(bits >= 64 ? ~0ULL : (1ULL << bits) - 1) {}
MessageCounter::Result MessageCounter::next(uint64_t seq) {
    Result r;
    r.event = (Event)wvt_rust_counter_next(seq, mask_, &started_, &expected_, &r.lost);
    return r;
}
