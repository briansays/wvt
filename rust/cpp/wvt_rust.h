#pragma once
// The Rust modules as C++ sees them (rust/crates/wvt-ffi). The files beside
// this one put them behind the headers in src/, so the rest of wvt does not
// change. They go away with the last C++ module (rust/PORTING.md).
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <string>

#include "io/iq_file.h"
#include "wire.h"

extern "C" {
struct WvtBuf {
    uint8_t* data;
    size_t len;
};
struct WvtFormat {
    int32_t fmt;
    bool swapIQ, bigEndian;
    int64_t headerBytes;
};
struct WvtIqFile {
    void* handle;
    const uint8_t* data;
    uint64_t size, dataEnd;
    WvtBuf error;
};
using WvtLogFn = void (*)(int32_t level, const uint8_t* part, size_t partLen, const uint8_t* text, size_t textLen);

WvtBuf wvt_rust_call(uint32_t op, const uint8_t* request, size_t len);
void wvt_rust_free(WvtBuf b);
void wvt_rust_set_log(WvtLogFn f);
void wvt_rust_decode(WvtFormat f, const uint8_t* src, size_t count, std::complex<float>* out);
void wvt_rust_encode(int32_t fmt, const std::complex<float>* src, size_t count, uint8_t* out);
WvtIqFile wvt_rust_iq_open(const uint8_t* path, size_t len, const std::atomic<bool>* truncated);
void wvt_rust_iq_close(void* f);
int64_t wvt_rust_iq_num_samples(const void* f, WvtFormat fp);
void wvt_rust_iq_read(const void* f, WvtFormat fp, int64_t start, size_t count, std::complex<float>* out);
}

namespace rust {

// The same numbers as in rust/crates/wvt-ffi/src/ops.rs.
enum class Op : uint32_t {
    Version = 0,
    JsonParse = 1,
    JsonQuote = 2,
    JsonNumber = 3,
    JsonWrite = 4,
    MessageText = 5,
    BlueParseHeader = 10,
    BlueParseKeywords = 11,
    BlueReadFile = 12,
    BlueDataEnd = 13,
    BlueSerializeHeader = 14,
    BlueSerializeKeywords = 15,
    BlueKeywordNumber = 16,
    BlueFormatCode = 17,
    BlueSampleFormat = 18,
    GuessMeta = 20,
    ParseIsoTime = 21,
    ParseFormatName = 22,
    MetaReadable = 23,
    SessionPath = 30,
    IsSession = 31,
    SessionToJson = 32,
    SessionFromJson = 33,
    SessionSave = 34,
    SessionLoad = 35,
    SessionRecording = 36,
    SigmfMetaPath = 40,
    SigmfReplace = 41,
    // Not used by wvt yet, only by parity_check:
    ChainLoad = 50,
    ChainSave = 51,
    CheckParams = 52,
    ChainItemFor = 53,
    FmtSI = 60,
    ParseSI = 61,
    Record = 70,
    Wav = 71,
    // For parity_dsp:
    Dsp = 80,
    // For parity_siggen:
    SiggenText = 90,
    SiggenRun = 91,
    SiggenLoad = 92,
    SiggenPreview = 93,
    SiggenFile = 94,
    SiggenLimits = 95,
    // For parity_net:
    NetMessage = 100,
    NetInfo = 101,
    NetAddress = 102,
    NetTracker = 103,
    NetFrames = 104,
    NetFormat = 110,
    NetTarget = 111,
    NetLoop = 112,
    NetDecode = 113,
    NetEncode = 114,
    NetScan = 115,
    LiveSim = 120,
    // The network (wvt_rust_net.h):
    NetNames = 129,
    NetPackInfo = 130,
    NetUdpAddress = 131,
    NetTcpAddress = 132,
    NetCheckBuiltinAddress = 133,
    NetPublishAddress = 134,
    NetPickAddress = 135,
    NetInterfaces = 136,
    NetDefaultAddress = 137,
    NetCheckHello = 138,
    FormatBuiltin = 140,
    FormatParse = 141,
    FormatLoad = 142,
    FormatScan = 143,
    FormatResolve = 144,
    FormatSummary = 145,
    FormatEndpointOf = 146,
    FormatCheckPublish = 147,
    FormatReaches = 148,
    FormatNumbers = 149,
};

// Runs a function. True: `answer` is its result as a message. False: it is
// the function's error text. A mistake in the bridge stops the program.
bool callRaw(Op op, const std::string& request, std::string& answer);

// `ptr` is null (no result wanted) or takes the result of `op`.
template <class R, class... A>
bool call(Op op, R* result, std::string& err, const A&... args) {
    wire::Enc e;
    e.all(args...);
    std::string answer;
    if (!callRaw(op, e.b, answer)) {
        err = answer;
        return false;
    }
    if (result) wire::Dec(answer).all(*result);
    return true;
}

// For a function that has no errors.
template <class R, class... A>
R get(Op op, const A&... args) {
    R r{};
    std::string err;
    call(op, &r, err, args...);
    return r;
}

// The text of a buffer that a function gave, without the byte for the outcome. Frees it.
std::string take(WvtBuf b);

// Sends Rust's log lines to wvt's log. `call` does it too.
void init();

inline WvtFormat format(const FormatParams& fp) { return {(int32_t)fp.fmt, fp.swapIQ, fp.bigEndian, fp.headerBytes}; }

}  // namespace rust
