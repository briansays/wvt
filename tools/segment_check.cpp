// Time segment self-test (issue #16): segmentRange() rules for -1, clamping
// and bad values, and computeOverview() on a sample range (it must read only
// inside the range and report file time). Also: a file that gets shorter
// while it is open (issue #41). Exit status is nonzero on failure.

#include <atomic>
#include <chrono>
#include <cmath>
#include <complex>
#include <cstdio>
#include <filesystem>
#include <system_error>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

#include "io/iq_file.h"
#include "common/os.h"

#include "dsp/engine.h"

namespace {
int failures = 0;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}

void testRange() {
    printf("segmentRange\n");
    const double fs = 1e6;
    const int64_t n = 100'000'000;  // 100 s
    auto r = segmentRange(-1, -1, fs, n);
    check(r.err.empty() && r.warn.empty() && r.s0 == 0 && r.s1 == n && r.whole(n), "-1 to -1 is the whole file");
    r = segmentRange(-1, 20, fs, n);
    check(r.err.empty() && r.s0 == 0 && r.s1 == 20'000'000, "-1 to 20: the first 20 s");
    r = segmentRange(80, -1, fs, n);
    check(r.err.empty() && r.s0 == 80'000'000 && r.s1 == n, "80 to -1: 80 s to the end");
    r = segmentRange(40, 50, fs, n);
    check(r.err.empty() && r.s0 == 40'000'000 && r.s1 == 50'000'000 && !r.whole(n), "40 to 50");
    r = segmentRange(-5, -0.5, fs, n);
    check(r.err.empty() && r.whole(n), "any negative value means -1");
    r = segmentRange(50, 40, fs, n);
    check(!r.err.empty() && r.whole(n), "end before start: error, whole file (" + r.err + ")");
    r = segmentRange(40, 40, fs, n);
    check(!r.err.empty(), "end equal to start: error");
    r = segmentRange(50, 40, fs, 0);
    check(!r.err.empty(), "end before start is an error with no file too");
    r = segmentRange(150, -1, fs, n);
    check(!r.err.empty() && r.whole(n), "start past the end of the file: error (" + r.err + ")");
    r = segmentRange(90, 200, fs, n);
    check(r.err.empty() && !r.warn.empty() && r.s0 == 90'000'000 && r.s1 == n, "end past the end: clamped with a warning");
    r = segmentRange(10, 10.0000001, fs, n);
    check(!r.err.empty(), "shorter than one sample: error");
    r = segmentRange(40, 50, fs, 0);
    check(r.err.empty() && r.s0 == 0 && r.s1 == 0, "no file: empty range, no error");
    // The values are seconds: a new rate selects new samples.
    r = segmentRange(40, 50, 2e6, 2 * n);
    check(r.s0 == 80'000'000 && r.s1 == 100'000'000, "seconds map through the sample rate");
}

// A 1 s cf32 file at 100 kS/s: amplitude 1 in the first half, 0.01 in the second.
void testOverview(const std::string& dir) {
    printf("overview range\n");
    const double fs = 100e3;
    const int64_t n = 100'000;
    std::vector<std::complex<float>> x(n);
    for (int64_t i = 0; i < n; ++i) {
        const float a = i < n / 2 ? 1.f : 0.01f;
        const double ph = 2 * M_PI * 1e3 * i / fs;
        x[i] = {a * (float)std::cos(ph), a * (float)std::sin(ph)};
    }
    std::vector<uint8_t> raw(n * 8);
    encodeSamples(SampleFormat::CF32, x.data(), n, raw.data());
    const std::string path = dir + "/two_level.cf32";
    FILE* f = fopen(path.c_str(), "wb");
    fwrite(raw.data(), 1, raw.size(), f);
    fclose(f);
    std::string err;
    auto file = IqFile::open(path, err);
    check(file != nullptr, "test file opens " + err);
    if (!file) return;
    CancelFn never = [] { return false; };

    OverviewReq whole;
    whole.src = Source{file, FormatParams{}, fs, 0};
    whole.points = 100;
    auto w = computeOverview(whole, never);
    check(w && w->t.size() == 100 && w->t.front() < 0.01 && w->t.back() > 0.99, "whole file: 100 points over 0..1 s");

    OverviewReq seg = whole;
    seg.s0 = n / 2 + 1000;
    seg.s1 = n - 1000;
    auto s = computeOverview(seg, never);
    bool inside = s && !s->t.empty(), quiet = inside;
    if (s)
        for (size_t i = 0; i < s->t.size(); ++i) {
            if (s->t[i] < 0.51 || s->t[i] > 0.99) inside = false;
            if (s->peak[i] > -39) quiet = false;  // the loud first half is not read
        }
    check(s && s->t.size() == 100, "segment: 100 points");
    check(inside, "segment: times are file time, inside 0.51..0.99 s");
    check(quiet, "segment: reads only the quiet half (peak -40 dBFS)");

    OverviewReq past = whole;
    past.s0 = n + 10;
    auto p = computeOverview(past, never);
    check(p && p->t.empty(), "range past the end of the file: no points");

    // Progress for the status bar (issue #75): unknown before, 100 % at the end.
    printf("progress\n");
    Progress pr;
    check(pr.fraction() < 0, "before a job: not known");
    computeOverview(whole, never, &pr);
    check(pr.fraction() == 1.f, "overview: 100 % when done");
    WaterfallReq wr;
    wr.src = whole.src;
    wr.s1 = n;
    computeWaterfall(wr, never, &pr);
    check(pr.fraction() == 1.f, "waterfall: 100 % when done");
    // A worker reports the job while it runs, and -1 when it is idle.
    std::atomic<bool> release{false};
    std::atomic<float> seen{-2};
    Worker<int, int> wk(
        [&](const int&, const CancelFn&, Progress* pg) {
            pg->reset(4);
            pg->add(1);
            while (!release) std::this_thread::sleep_for(std::chrono::milliseconds(1));
            return std::make_shared<int>(0);
        },
        {});
    wk.submit(1);
    for (int i = 0; i < 1000 && wk.progress() != 0.25f; ++i) std::this_thread::sleep_for(std::chrono::milliseconds(1));
    seen = wk.progress();
    release = true;
    for (int i = 0; i < 1000 && wk.busy(); ++i) std::this_thread::sleep_for(std::chrono::milliseconds(1));
    check(seen == 0.25f && wk.progress() < 0, "worker: 25 % while it runs, not known when idle");
    os::removeFile(path);
}
}  // namespace

// Another program truncates an open file: reads past the new end give zeros
// and set truncated(), and wvt does not stop with SIGBUS. Windows does not let
// a program truncate a mapped file, so there the truncate must fail and the
// data must stay.
void testTruncated(const std::string& dir) {
    printf("file truncated while open\n");
    const std::string path = dir + "/trunc.cf32";
    const int64_t n = 64 * 1024;  // 512 kB of cf32
    {
        std::vector<std::complex<float>> v((size_t)n, {0.5f, -0.25f});
        FILE* f = fopen(path.c_str(), "wb");
        fwrite(v.data(), sizeof v[0], v.size(), f);
        fclose(f);
    }
    std::string err;
    auto file = IqFile::open(path, err);
    check(file != nullptr, "opened: " + err);
    if (!file) return;
    FormatParams fp;
    std::vector<std::complex<float>> out(1024);
    file->read(fp, 0, 1024, out.data());  // the first page is now mapped
    check(!file->truncated() && out[5] == std::complex<float>(0.5f, -0.25f), "before: data, not truncated");
    std::error_code ec;
    std::filesystem::resize_file(std::filesystem::path(path), 16 * 1024, ec);
#ifdef _WIN32
    check((bool)ec, "Windows refuses to truncate the mapped file: " + ec.message());
    file.reset();
    os::removeFile(path);
    return;
#else
    if (ec) printf("truncate: %s\n", ec.message().c_str());
#endif
    file->read(fp, n - 1024, 1024, out.data());  // past the new end
    bool zeros = true;
    for (const auto& s : out) zeros = zeros && s == std::complex<float>(0, 0);
    check(zeros, "a read past the new end gives zeros (no SIGBUS)");
    std::vector<uint8_t> raw(4096, 0xff);
    memcpy(raw.data(), file->data() + 300 * 1024, raw.size());  // the raw bytes (GPU upload path)
    check(raw[0] == 0 && raw[4095] == 0, "the raw mapping past the new end reads as zeros");
    file->read(fp, 100, 4, out.data());
    check(out[0] == std::complex<float>(0.5f, -0.25f), "the part before the new end still reads");
    check(file->truncated(), "truncated() reports it");
    file.reset();
    os::removeFile(path);
}

int main() {
    const std::string tmpl = os::makeTempDir("wvt_segment_check_");
    if (tmpl.empty()) {
        perror("makeTempDir");
        return 1;
    }
    testRange();
    testOverview(tmpl);
    testTruncated(tmpl);
    os::removeTree(tmpl);
    printf(failures ? "%d FAILED\n" : "all passed\n", failures);
    return failures ? 1 : 0;
}
