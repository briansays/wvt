#pragma once
#include <atomic>
#include <cmath>
#include <complex>
#include <cstdint>
#include <memory>
#include <string>
#include <vector>

enum class SampleFormat : int { CF32 = 0, CI16, CI8, CU8, CF64, CI32, Count };

const char* formatName(SampleFormat f);
int formatBytesPerSample(SampleFormat f);  // bytes per complex sample

// How to interpret the raw bytes of a file. Lives outside IqFile so that the
// UI can change it at any time and workers get a consistent snapshot.
struct FormatParams {
    SampleFormat fmt = SampleFormat::CF32;
    int64_t headerBytes = 0;
    bool swapIQ = false;
    bool bigEndian = false;
    bool operator==(const FormatParams&) const = default;
};

// Decodes `count` packed complex samples in format `fp` (header ignored) into
// floats normalized to roughly [-1, 1].
void decodeSamples(const FormatParams& fp, const uint8_t* src, int64_t count, std::complex<float>* out);
// The inverse: little-endian packed samples, integer formats clip at full scale.
void encodeSamples(SampleFormat fmt, const std::complex<float>* in, int64_t count, uint8_t* dst);

// Read-only memory-mapped IQ recording. Immutable after open(), so it can be
// shared between threads; the mapping lives until the last reference drops.
//
// If another program makes the file shorter while it is open, a read past
// the new end would raise SIGBUS and stop wvt. A SIGBUS handler for these
// mappings puts zero pages there instead, so the read gets zeros, and
// truncated() becomes true (issue #41). wvt does not support viewing a file
// while it is still being written.
class IqFile {
public:
    static std::shared_ptr<IqFile> open(const std::string& path, std::string& err);
    ~IqFile();
    IqFile(const IqFile&) = delete;
    IqFile& operator=(const IqFile&) = delete;

    const std::string& path() const { return path_; }
    uint64_t sizeBytes() const { return size_; }
    int64_t numSamples(const FormatParams& fp) const;
    const uint8_t* data() const { return data_; }  // the raw mapped bytes (GPU upload)
    // The file got shorter after open(): the samples past its new end read as zeros.
    bool truncated() const { return truncated_.load(std::memory_order_relaxed); }

    // The byte where the samples end: the file size, or for a BLUE file the
    // end of its data (the extended header after it is not samples).
    uint64_t dataEnd() const { return dataEnd_; }

    // Reads `count` complex samples starting at sample `start`, normalized to
    // roughly [-1, 1]. Samples outside the file are zero-filled.
    void read(const FormatParams& fp, int64_t start, int64_t count, std::complex<float>* out) const;

private:
    IqFile() = default;
    std::string path_;
    const uint8_t* data_ = nullptr;
    uint64_t size_ = 0;
    uint64_t dataEnd_ = 0;
    int slot_ = -1;  // in the SIGBUS (Windows: exception) handler's table of mappings
#ifdef _WIN32
    void* mapping_ = nullptr;  // the mapping handle when slot_ is -1
#endif
    std::atomic<bool> truncated_{false};
    void findDataEnd();
    friend struct MapGuard;
};

// A SigMF annotation (issue #121): a time span of the recording, and as an
// option a frequency band, with a label.
struct SigmfAnnotation {
    int64_t start = 0;   // core:sample_start
    int64_t count = -1;  // core:sample_count; -1 = none (a point in time)
    double fLo = NAN, fHi = NAN;  // core:freq_lower_edge / core:freq_upper_edge (Hz); NaN = none
    std::string label, comment, generator;  // core:label, core:comment, core:generator
};

// Metadata inferred from a SigMF sidecar, gqrx-style filename, or extension.
struct FileMetaGuess {
    std::string dataPath;  // file to actually open (e.g. .sigmf-meta -> .sigmf-data)
    bool haveFmt = false;
    SampleFormat fmt = SampleFormat::CF32;
    bool bigEndian = false;
    bool haveRate = false;
    double rate = 0;
    bool haveFc = false;
    double fc = 0;
    double startTime = 0;  // SigMF core:datetime of the first capture (s since 1970, UTC); 0 = unknown
    int64_t headerBytes = 0;  // bytes before the first sample (a BLUE header)
    std::string source;  // human-readable note of where the guess came from
    std::string badType;  // SigMF core:datatype that wvt cannot read (e.g. "ri16_le"); empty = none
    std::string unreadable;  // why wvt cannot read the samples (a BLUE file it does not support); empty = none
    // SigMF annotations, by core:sample_start; at most kMaxAnnotations (the
    // rest are counted in annotationsDropped).
    static constexpr size_t kMaxAnnotations = 1'000'000;
    std::vector<SigmfAnnotation> annotations;
    size_t annotationsDropped = 0;
};
FileMetaGuess guessMeta(const std::string& path);
// Sets the format, byte order and header size that `g` found; the rest of fp stays.
void applyMeta(const FileMetaGuess& g, FormatParams& fp);
// False, with a message in `err`, if the file has a SigMF datatype that wvt
// cannot read (issue #44). Reading it as cf32 would show noise.
bool metaReadable(const FileMetaGuess& g, std::string& err);
double parseIsoTime(const std::string& s);  // SigMF core:datetime -> s since 1970 (0 = bad)
bool parseFormatName(const std::string& s, SampleFormat& fmt, bool& bigEndian);
