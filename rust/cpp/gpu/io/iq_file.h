#pragma once
// In place of src/io/iq_file.h for the GPU kernels in wvt-rs: the same names, for a file that
// Rust has mapped (rust/cpp/gpu_shim.cpp). The kernels read the mapped bytes themselves.
#include <complex>
#include <cstdint>

enum class SampleFormat : int { CF32 = 0, CI16, CI8, CU8, CF64, CI32, Count };

int formatBytesPerSample(SampleFormat f);  // bytes per complex sample

struct FormatParams {
    SampleFormat fmt = SampleFormat::CF32;
    int64_t headerBytes = 0;
    bool swapIQ = false;
    bool bigEndian = false;
};

class IqFile {
public:
    // Reads samples as floats, zeros outside the file.
    using Read = void (*)(void* ctx, int64_t start, int64_t count, float* out);
    IqFile(const uint8_t* data, uint64_t size, int64_t samples, void* ctx, Read read)
        : data_(data), size_(size), samples_(samples), ctx_(ctx), read_(read) {}

    uint64_t sizeBytes() const { return size_; }
    int64_t numSamples(const FormatParams&) const { return samples_; }
    const uint8_t* data() const { return data_; }
    void read(const FormatParams&, int64_t start, int64_t count, std::complex<float>* out) const {
        read_(ctx_, start, count, reinterpret_cast<float*>(out));
    }

private:
    const uint8_t* data_;
    uint64_t size_;
    int64_t samples_;
    void* ctx_;
    Read read_;
};
