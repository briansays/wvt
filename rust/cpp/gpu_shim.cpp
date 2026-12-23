// The GPU kernels of wvt (src/gpu/gpu_metal.mm, src/gpu/gpu_cuda.cu) for Rust, as C functions.
// crates/wvt-gpu/src/backend.rs declares the same structs. The rules around the calls (when to
// try the GPU, and when to use the CPU after an error) are in Rust: gpu_common.cpp is not used.
#include <algorithm>
#include <cstdio>
#include <exception>
#include <string>
#include <thread>
#include <vector>

#include "dsp/dsp.h"
#include "gpu/gpu_backend.h"

int formatBytesPerSample(SampleFormat f) {
    switch (f) {
        case SampleFormat::CI8:
        case SampleFormat::CU8: return 2;
        case SampleFormat::CI16: return 4;
        case SampleFormat::CF64: return 16;
        default: return 8;
    }
}

// The two functions of the rest of the C++ code that gpu_cuda.cu calls.
namespace {
GpuInfo probed;  // of the last probe, which is before the jobs
}
const GpuInfo& gpuInfo() { return probed; }

// As in src/dsp/dsp.cpp.
void parallelFor(int n, const std::function<void(int, int)>& fn, int minChunk) {
    if (n <= 0) return;
    const int hw = static_cast<int>(std::clamp(std::thread::hardware_concurrency(), 1u, 16u));
    const int count = std::clamp(n / std::max(1, minChunk), 1, hw);
    const auto start = [&](int t) { return static_cast<int>(static_cast<int64_t>(n) * t / count); };
    std::vector<std::thread> others;
    others.reserve(static_cast<size_t>(count) - 1);
    for (int t = 1; t < count; ++t) others.emplace_back([&fn, b = start(t), e = start(t + 1)] { fn(b, e); });
    fn(0, start(1));
    for (std::thread& t : others) t.join();
}

extern "C" {
struct WvtGpuInfo {
    int available, device;
    char backend[16], name[256], model[128], version[128], reason[1024];
};
struct WvtGpuFormat {
    int fmt;
    int64_t header;
    int swapIQ, bigEndian;
};
struct WvtGpuFile {
    const uint8_t* data;
    uint64_t size;
    int64_t samples;
    WvtGpuFormat format;
};
// The caller of a job. ctx goes back to its functions.
struct WvtGpuCall {
    void* ctx;
    IqFile::Read read;
    int (*cancelled)(void* ctx);
    Progress::Add progress;
    int oom;         // out: the GPU ran out of memory
    char err[1024];  // out: why it failed
};
struct WvtGpuSpec {
    double s0, hop;
    int rows, avg, n, cols;
    const float* win;
    float norm;
};
struct WvtGpuChan {
    int64_t inStart, outLen;
    double frac;
    const float* h;
    int decim, taps;
};
struct WvtGpuLimits {
    double specBudget, specMinInput, liveMaxRate, liveMinInput, chanMinMacs, fftMinPoints;
    int fftMinSize;
};
}

namespace {
template <size_t N>
void put(char (&to)[N], const std::string& s) {
    snprintf(to, N, "%s", s.c_str());
}
FormatParams formatOf(const WvtGpuFormat& f) {
    FormatParams p;
    p.fmt = static_cast<SampleFormat>(f.fmt);
    p.headerBytes = f.header;
    p.swapIQ = f.swapIQ != 0;
    p.bigEndian = f.bigEndian != 0;
    return p;
}
// Runs a job. No exception goes to Rust.
template <class Job>
int guarded(WvtGpuCall* c, Job&& job) {
    std::string err;
    bool oom = false;
    GpuStatus st = GpuStatus::Failed;
    try {
        st = job(err, oom);
    } catch (const std::bad_alloc&) {
        err = "out of memory";
        oom = true;
    } catch (const std::exception& e) {
        err = e.what();
    } catch (...) {
        err = "unknown exception";
    }
    c->oom = oom;
    put(c->err, err);
    return static_cast<int>(st);
}
}  // namespace

extern "C" {
void wvt_gpu_probe(int device, WvtGpuInfo* out) {
    GpuInfo info;
    try {
        gpuBackendProbe(device, info);
    } catch (const std::exception& e) {
        info.available = false;
        info.reason = e.what();
    }
    probed = info;
    out->available = info.available;
    out->device = info.device;
    put(out->backend, gpuBackendName());
    put(out->name, info.name);
    put(out->model, info.model);
    put(out->version, info.version);
    put(out->reason, info.reason);
}
// One line for each device.
void wvt_gpu_list(char* out, size_t size) {
    std::string all;
    try {
        for (const std::string& s : gpuBackendList()) all += s + "\n";
    } catch (const std::exception& e) {
        all = e.what();
    }
    snprintf(out, size, "%s", all.c_str());
}
void wvt_gpu_limits(WvtGpuLimits* out) {
    const GpuLimits l = gpuBackendLimits();
    *out = {l.specBudget, l.specMinInput, l.liveMaxRate, l.liveMinInput, l.chanMinMacs, l.fftMinPoints, l.fftMinSize};
}

int wvt_gpu_spectrogram(const WvtGpuFile* f, const WvtGpuSpec* s, float* lin, WvtGpuCall* c) {
    return guarded(c, [&](std::string& err, bool& oom) {
        const IqFile file(f->data, f->size, f->samples, c->ctx, c->read);
        Progress progress(c->ctx, c->progress);
        SpecJob j;
        j.file = &file;
        j.fp = formatOf(f->format);
        j.s0 = s->s0;
        j.hop = s->hop;
        j.rows = s->rows;
        j.avg = s->avg;
        j.n = s->n;
        j.cols = s->cols;
        j.win = s->win;
        j.norm = s->norm;
        j.progress = &progress;
        return gpuBackendSpectrogram(j, lin, [c] { return c->cancelled(c->ctx) != 0; }, err, oom);
    });
}
int wvt_gpu_channelize(const WvtGpuFile* f, const WvtGpuChan* s, float* y, WvtGpuCall* c) {
    return guarded(c, [&](std::string& err, bool& oom) {
        const IqFile file(f->data, f->size, f->samples, c->ctx, c->read);
        Progress progress(c->ctx, c->progress);
        ChanJob j;
        j.file = &file;
        j.fp = formatOf(f->format);
        j.inStart = s->inStart;
        j.outLen = s->outLen;
        j.decim = s->decim;
        j.frac = s->frac;
        j.h = s->h;
        j.taps = s->taps;
        j.progress = &progress;
        return gpuBackendChannelize(j, y, [c] { return c->cancelled(c->ctx) != 0; }, err, oom);
    });
}
int wvt_gpu_fft(float* data, int n, int batch, int inverse, WvtGpuCall* c) {
    return guarded(c, [&](std::string& err, bool& oom) {
        return gpuBackendFftBatch(data, n, batch, inverse != 0, [c] { return c->cancelled(c->ctx) != 0; }, err, oom);
    });
}
GpuLiveImpl* wvt_gpu_live_create() {
    try {
        return gpuBackendLiveCreate();
    } catch (...) {
        return nullptr;
    }
}
void wvt_gpu_live_destroy(GpuLiveImpl* live) { gpuBackendLiveDestroy(live); }
int wvt_gpu_live_run(GpuLiveImpl* live, const uint8_t* raw, const WvtGpuFormat* f, int n, int frames, const float* win,
                     float* pw, WvtGpuCall* c) {
    return guarded(c, [&](std::string& err, bool& oom) {
        return gpuBackendLiveRun(live, raw, formatOf(*f), n, frames, win, pw, err, oom);
    });
}
}
