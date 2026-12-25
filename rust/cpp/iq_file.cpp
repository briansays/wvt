// io/iq_file.h on the Rust modules wvt-io::{format, iq_file, meta}.
#include "io/iq_file.h"

#include <mutex>
#include <utility>

#include "wvt_rust.h"

using rust::Op;

const char* formatName(SampleFormat f) {
    switch (f) {
        case SampleFormat::CF32: return "cf32 (complex float32)";
        case SampleFormat::CI16: return "ci16 (complex int16)";
        case SampleFormat::CI8: return "ci8 (complex int8)";
        case SampleFormat::CU8: return "cu8 (complex uint8, RTL-SDR)";
        case SampleFormat::CF64: return "cf64 (complex float64)";
        case SampleFormat::CI32: return "ci32 (complex int32)";
        default: return "?";
    }
}
int formatBytesPerSample(SampleFormat f) {
    switch (f) {
        case SampleFormat::CI16: return 4;
        case SampleFormat::CI8:
        case SampleFormat::CU8: return 2;
        case SampleFormat::CF64: return 16;
        default: return 8;
    }
}

void decodeSamples(const FormatParams& fp, const uint8_t* src, int64_t count, std::complex<float>* out) {
    if (count > 0) wvt_rust_decode(rust::format(fp), src, (size_t)count, out);
}
void encodeSamples(SampleFormat fmt, const std::complex<float>* in, int64_t count, uint8_t* dst) {
    if (count > 0) wvt_rust_encode((int32_t)fmt, in, (size_t)count, dst);
}

// The header has no member for the Rust file: `slot_` is its place in this table.
struct MapGuard {
    static std::mutex m;
    static std::vector<void*> files;
    static int add(void* f) {
        std::lock_guard<std::mutex> lk(m);
        for (size_t i = 0; i < files.size(); ++i) {
            if (!files[i]) {
                files[i] = f;
                return (int)i;
            }
        }
        files.push_back(f);
        return (int)files.size() - 1;
    }
    static void* get(const IqFile* f) {
        std::lock_guard<std::mutex> lk(m);
        return files[(size_t)f->slot_];
    }
    static void* take(const IqFile* f) {
        std::lock_guard<std::mutex> lk(m);
        return std::exchange(files[(size_t)f->slot_], nullptr);
    }
};
std::mutex MapGuard::m;
std::vector<void*> MapGuard::files;

std::shared_ptr<IqFile> IqFile::open(const std::string& path, std::string& err) {
    rust::init();
    std::shared_ptr<IqFile> f(new IqFile());
    const WvtIqFile r = wvt_rust_iq_open((const uint8_t*)path.data(), path.size(), &f->truncated_);
    if (!r.handle) {
        err.assign((const char*)r.error.data + 1, r.error.len - 1);
        wvt_rust_free(r.error);
        return nullptr;
    }
    f->path_ = path;
    f->data_ = r.size ? r.data : nullptr;
    f->size_ = r.size;
    f->dataEnd_ = r.dataEnd;
    f->slot_ = MapGuard::add(r.handle);
    return f;
}
IqFile::~IqFile() {
    if (slot_ >= 0) wvt_rust_iq_close(MapGuard::take(this));
}
int64_t IqFile::numSamples(const FormatParams& fp) const { return wvt_rust_iq_num_samples(MapGuard::get(this), rust::format(fp)); }
void IqFile::read(const FormatParams& fp, int64_t start, int64_t count, std::complex<float>* out) const {
    if (count > 0) wvt_rust_iq_read(MapGuard::get(this), rust::format(fp), start, (size_t)count, out);
}

FileMetaGuess guessMeta(const std::string& path) { return rust::get<FileMetaGuess>(Op::GuessMeta, path); }

void applyMeta(const FileMetaGuess& g, FormatParams& fp) {
    if (g.haveFmt) {
        fp.fmt = g.fmt;
        fp.bigEndian = g.bigEndian;
    }
    fp.headerBytes = g.headerBytes;
}
bool metaReadable(const FileMetaGuess& g, std::string& err) {
    if (g.unreadable.empty() && g.badType.empty()) return true;
    return rust::call<int>(Op::MetaReadable, nullptr, err, g);
}
double parseIsoTime(const std::string& s) { return rust::get<double>(Op::ParseIsoTime, s); }

bool parseFormatName(const std::string& s, SampleFormat& fmt, bool& bigEndian) {
    wire::Enc e;
    e.all(s);
    std::string answer;
    if (!rust::callRaw(Op::ParseFormatName, e.b, answer)) return false;
    wire::Dec(answer).all(fmt, bigEndian);
    return true;
}
