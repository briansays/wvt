// BLUE file self-test (issue #133): the header at its fixed byte offsets, the
// extended header keywords, and reading BLUE files of either byte order
// through guessMeta and IqFile. The files are built byte by byte here, not
// with blue::serializeHeader, so a mistake in both the writer and the reader
// cannot hide. Exit status is nonzero on failure.

#include <algorithm>
#include <cmath>
#include <complex>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <random>
#include <string>
#include <vector>

#include "common/os.h"
#include "io/bluefile.h"
#include "io/iq_file.h"

namespace {
int failures = 0;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}

// Little- or big-endian byte builder.
struct Bytes {
    std::vector<uint8_t> b;
    bool be = false;
    explicit Bytes(size_t n = 0, bool bigEndian = false) : b(n, 0), be(bigEndian) {}
    template <class T>
    void set(size_t at, T v) {
        uint8_t x[sizeof(T)];
        memcpy(x, &v, sizeof(T));  // the checks run on little-endian hosts
        if (be) std::reverse(x, x + sizeof(T));
        if (b.size() < at + sizeof(T)) b.resize(at + sizeof(T), 0);
        memcpy(b.data() + at, x, sizeof(T));
    }
    void text(size_t at, const std::string& s) {
        if (b.size() < at + s.size()) b.resize(at + s.size(), 0);
        memcpy(b.data() + at, s.data(), s.size());
    }
    template <class T>
    void add(T v) { set(b.size(), v); }
    void addText(const std::string& s) { text(b.size(), s); }
};

// A header control block, the way X-Midas lays it out.
Bytes hcb(bool be, const char* format, double dataSize, int32_t type = 1000, double xdelta = 1e-6) {
    Bytes h(512, be);
    h.text(0, "BLUE");
    h.text(4, be ? "IEEE" : "EEEI");
    h.text(8, be ? "IEEE" : "EEEI");
    h.set<double>(32, 512);
    h.set<double>(40, dataSize);
    h.set<int32_t>(48, type);
    h.text(52, format);
    h.set<double>(256, 0);
    h.set<double>(264, xdelta);
    h.set<int32_t>(272, 1);
    return h;
}

// Type 2000: frames of `subsize` samples, `ydelta` seconds apart (xdelta 1 us).
Bytes framedHcb(bool be, const char* format, double dataSize, int32_t subsize, double ydelta) {
    Bytes h = hcb(be, format, dataSize, 2000);
    h.set<int32_t>(276, subsize);
    h.set<double>(280, 0);
    h.set<double>(288, ydelta);
    h.set<int32_t>(296, 1);
    return h;
}

// One extended header keyword record (lkey, lext, ltag, type, value, tag, padding).
void keyword(Bytes& out, const std::string& tag, char type, const std::vector<uint8_t>& value) {
    size_t lkey = 8 + value.size() + tag.size();
    lkey += (8 - lkey % 8) % 8;
    const size_t at = out.b.size();
    out.add<int32_t>((int32_t)lkey);
    out.add<int16_t>((int16_t)(lkey - value.size()));
    out.add<int8_t>((int8_t)tag.size());
    out.add<char>(type);
    out.b.insert(out.b.end(), value.begin(), value.end());
    out.addText(tag);
    out.b.resize(at + lkey, 0);
}

template <class T>
std::vector<uint8_t> num(T v, bool be) {
    Bytes x(0, be);
    x.add<T>(v);
    return x.b;
}

std::vector<uint8_t> str(const std::string& s) { return std::vector<uint8_t>(s.begin(), s.end()); }

bool writeFile(const std::string& path, const std::vector<uint8_t>& b) {
    FILE* f = fopen(path.c_str(), "wb");
    if (!f) return false;
    const bool ok = fwrite(b.data(), 1, b.size(), f) == b.size();
    return fclose(f) == 0 && ok;
}

// Appends an extended header at the next 512-byte block and points the header at it.
void attachExt(Bytes& file, const Bytes& ext) {
    file.b.resize((file.b.size() + 511) / 512 * 512, 0);
    file.set<int32_t>(24, (int32_t)(file.b.size() / 512));
    file.set<int32_t>(28, (int32_t)ext.b.size());
    file.b.insert(file.b.end(), ext.b.begin(), ext.b.end());
}

void testSerialize() {
    printf("header and keyword layout:\n");
    blue::Header h;
    h.dataSize = 4096;
    h.type = 1000;
    h.format[0] = 'C';
    h.format[1] = 'I';
    h.timecode = 2.5e9;
    h.xdelta = 1 / 2.4e6;
    h.xunits = 1;
    h.mainKeywords.push_back(blue::textKeyword("IO", "wvt"));
    const std::vector<uint8_t> b = blue::serializeHeader(h);
    Bytes want = hcb(false, "CI", 4096, 1000, 1 / 2.4e6);
    want.set<double>(56, 2.5e9);
    want.set<int32_t>(160, 7);
    want.text(164, std::string("IO=wvt\0", 7));
    check(b.size() == 512, "the header is 512 bytes");
    check(b == want.b, "every field at its X-Midas offset (version, reps, data_start/size, type, format, timecode, keywords, xdelta, xunits)");

    {
        blue::Header f2;
        f2.type = 2000;
        f2.xdelta = 1e-6;
        f2.subsize = 256;
        f2.ydelta = 256e-6;
        Bytes want2 = framedHcb(false, "CF", 0, 256, 256e-6);
        check(blue::serializeHeader(f2) == want2.b, "type 2000: subsize, ystart, ydelta, yunits at 276-296");
        blue::Header back2;
        std::string e2;
        check(blue::parseHeader(want2.b.data(), 512, back2, e2) && back2.framed() && back2.subsize == 256 &&
                  back2.ydelta == 256e-6 && back2.yunits == 1,
              "type 2000 fields read back");
    }

    blue::Header back;
    std::string err;
    check(blue::parseHeader(b.data(), b.size(), back, err) && back.dataSize == 4096 && back.type == 1000 &&
              back.format[1] == 'I' && back.timecode == 2.5e9 && back.xdelta == 1 / 2.4e6 && back.xunits == 1 &&
              !back.headBigEndian && !back.dataBigEndian,
          "serialize, then parse: the same fields");
    double v = 0;
    check(back.find("io") && back.find("IO")->text == "wvt" && !back.find("IO")->number(v), "header keyword field, case ignored");

    const std::vector<uint8_t> k = blue::serializeKeywords({blue::numberKeyword("RF_FREQ", 915e6), blue::textKeyword("HW", "rtl")});
    Bytes wantK;
    keyword(wantK, "RF_FREQ", 'D', num<double>(915e6, false));
    keyword(wantK, "HW", 'A', str("rtl"));
    check(k == wantK.b, "keyword records: lkey, lext, ltag, type, value, tag, padded to 8");
    check(k.size() == 24 + 16 && k[0] == 24 && k[4] == 16 && k[6] == 7 && k[7] == 'D', "RF_FREQ record: lkey 24, lext 16, ltag 7");
    std::vector<blue::Keyword> kk;
    check(blue::parseKeywords(k.data(), k.size(), false, kk, err) && kk.size() == 2 && kk[0].tag == "RF_FREQ" &&
              kk[0].num == 915e6 && kk[1].text == "rtl",
          "keywords read back");

    char code[2];
    SampleFormat f;
    bool all = true;
    for (SampleFormat s : {SampleFormat::CI8, SampleFormat::CI16, SampleFormat::CI32, SampleFormat::CF32, SampleFormat::CF64})
        all = all && blue::formatCode(s, code) && blue::sampleFormat(code, f) && f == s;
    check(all, "format codes CB, CI, CL, CF, CD both ways");
    check(!blue::formatCode(SampleFormat::CU8, code), "cu8 has no BLUE code");
    const char sf[2] = {'S', 'F'};
    check(!blue::sampleFormat(sf, f), "scalar SF is not a complex format");
}

void testRead(const std::string& dir) {
    printf("reading BLUE files:\n");
    std::string err;

    // Little-endian cf32, extended header after the data, odd extension.
    {
        const int n = 1000;
        Bytes file = hcb(false, "CF", n * 8.0, 1000, 1 / 2e6);
        file.set<double>(56, 1767225600.0 - blue::kEpoch1950);  // 2026-01-01 00:00 UTC
        for (int i = 0; i < n; ++i) {
            file.add<float>((float)std::cos(0.01 * i));
            file.add<float>((float)std::sin(0.01 * i));
        }
        Bytes ext;
        keyword(ext, "COL_RF", 'D', num<double>(433.92e6, false));
        keyword(ext, "TC_PREC", 'A', str("0.25"));
        attachExt(file, ext);
        const std::string path = dir + "/le_cf32.dat";
        check(writeFile(path, file.b), "write " + path);
        const FileMetaGuess g = guessMeta(path);
        check(g.source == "BLUE header" && g.haveFmt && g.fmt == SampleFormat::CF32 && !g.bigEndian && g.headerBytes == 512,
              "found by its header despite .dat: cf32, little-endian, 512-byte header");
        check(g.haveRate && std::fabs(g.rate - 2e6) < 1e-6, "rate from xdelta");
        check(g.haveFc && g.fc == 433.92e6, "frequency from COL_RF");
        check(std::fabs(g.startTime - 1767225600.25) < 1e-6, "start time from the 1950 timecode plus TC_PREC");
        check(metaReadable(g, err), "readable");
        auto f = IqFile::open(path, err);
        FormatParams fp;
        applyMeta(g, fp);
        check(f && f->numSamples(fp) == n, "the extended header after the data is not counted as samples");
        if (f) {
            std::vector<std::complex<float>> s(n);
            f->read(fp, 0, n, s.data());
            check(std::abs(s[0] - std::complex<float>(1, 0)) < 1e-6f &&
                      std::abs(s[n - 1] - std::complex<float>((float)std::cos(0.01 * (n - 1)), (float)std::sin(0.01 * (n - 1)))) < 1e-6f,
                  "first and last samples");
        }
    }

    // Big-endian ci16, keywords in big-endian, frequency as an L keyword.
    {
        const int n = 500;
        Bytes file = hcb(true, "CI", n * 4.0, 1001, 1 / 1e6);
        for (int i = 0; i < n; ++i) {
            file.add<int16_t>((int16_t)(i * 10));
            file.add<int16_t>((int16_t)(-i * 10));
        }
        Bytes ext(0, true);
        keyword(ext, "RF_FREQ", 'L', num<int32_t>(100000000, true));
        attachExt(file, ext);
        const std::string path = dir + "/be_ci16.tmp";
        check(writeFile(path, file.b), "write " + path);
        const FileMetaGuess g = guessMeta(path);
        check(g.haveFmt && g.fmt == SampleFormat::CI16 && g.bigEndian && g.haveRate && g.rate == 1e6 && g.haveFc && g.fc == 100e6,
              "IEEE: big-endian ci16, 1 MS/s, RF_FREQ as an int32 keyword, type 1001");
        check(g.startTime == 0, "timecode 0: start time unknown");
        auto f = IqFile::open(path, err);
        FormatParams fp;
        applyMeta(g, fp);
        check(f && f->numSamples(fp) == n, "500 samples");
        if (f) {
            std::complex<float> s;
            f->read(fp, 7, 1, &s);
            check(std::fabs(s.real() - 70 / 32768.f) < 1e-6f && std::fabs(s.imag() + 70 / 32768.f) < 1e-6f, "sample 7 decoded big-endian");
        }
    }

    // data_size 0 and no extended header (a writer that stopped early): up to the file end.
    {
        Bytes file = hcb(false, "CB", 0);
        for (int i = 0; i < 300; ++i) file.add<int8_t>((int8_t)i);
        const std::string path = dir + "/unfinished.tmp";
        writeFile(path, file.b);
        const FileMetaGuess g = guessMeta(path);
        auto f = IqFile::open(path, err);
        FormatParams fp;
        applyMeta(g, fp);
        check(g.fmt == SampleFormat::CI8 && f && f->numSamples(fp) == 150, "data_size 0: the samples run to the file end");
    }

    // A data_size shorter than the file (padding after the data, no extended header).
    {
        Bytes file = hcb(false, "CF", 80);
        file.b.resize(512 + 1024, 0);
        const std::string path = dir + "/padded.tmp";
        writeFile(path, file.b);
        auto f = IqFile::open(path, err);
        FormatParams fp;
        applyMeta(guessMeta(path), fp);
        check(f && f->numSamples(fp) == 10, "data_size is the limit");
        FormatParams raw;  // read as a raw file with the header skipped: still limited
        raw.headerBytes = 512;
        check(f && f->numSamples(raw) == 10, "the limit holds with read settings set by hand");
    }

    // Type 2000 of time samples: frames read one after the other.
    {
        const int sub = 100, frames = 5;
        Bytes file = framedHcb(false, "CI", sub * frames * 4.0, sub, sub * 1e-6);
        for (int i = 0; i < sub * frames; ++i) {
            file.add<int16_t>((int16_t)i);
            file.add<int16_t>(0);
        }
        Bytes ext;
        keyword(ext, "RF_FREQ", 'D', num<double>(1e9, false));
        attachExt(file, ext);
        const std::string path = dir + "/framed.tmp";
        writeFile(path, file.b);
        const FileMetaGuess g = guessMeta(path);
        std::string e;
        auto f = IqFile::open(path, err);
        FormatParams fp;
        applyMeta(g, fp);
        check(metaReadable(g, e) && g.fmt == SampleFormat::CI16 && g.rate == 1e6 && g.fc == 1e9, "type 2000 of time samples: readable");
        check(g.source == "BLUE header (type 2000, 100-sample frames)", "the note names the frames: " + g.source);
        check(f && f->numSamples(fp) == sub * frames, "all frames, as one stream, without the extended header");
        if (f) {
            std::complex<float> s;
            f->read(fp, 250, 1, &s);
            check(std::fabs(s.real() - 250 / 32768.f) < 1e-7f, "sample 250 is in frame 3, in order");
        }
    }
    for (const double ydelta : {150e-6, 50e-6}) {
        Bytes file = framedHcb(false, "CF", 800, 100, ydelta);
        file.b.resize(512 + 800, 0);
        const std::string path = dir + "/framed_gaps.tmp";
        writeFile(path, file.b);
        const FileMetaGuess g = guessMeta(path);
        std::string e;
        const char* word = ydelta > 100e-6 ? "gaps" : "overlaps";
        check(metaReadable(g, e) && g.source.find(word) != std::string::npos,
              std::string("frames with ") + word + ": read, and the note says so: " + g.source);
    }

    // The frequency in the header's own keyword field.
    {
        Bytes file = hcb(false, "CF", 16);
        const std::string kw = std::string("RF_FREQ=2.4e9\0X=1\0", 18);
        file.set<int32_t>(160, (int32_t)kw.size());
        file.text(164, kw);
        file.b.resize(512 + 16, 0);
        const std::string path = dir + "/mainkw.tmp";
        writeFile(path, file.b);
        const FileMetaGuess g = guessMeta(path);
        check(g.haveFc && g.fc == 2.4e9, "RF_FREQ from the header keyword field");
    }

    // What wvt does not read.
    auto refused = [&](const char* what, Bytes file, const char* needle) {
        file.b.resize(512 + 64, 0);
        const std::string path = dir + "/refused.tmp";
        writeFile(path, file.b);
        const FileMetaGuess g = guessMeta(path);
        std::string e;
        const bool ok = !metaReadable(g, e) && e.find(needle) != std::string::npos;
        check(ok, std::string(what) + ": " + e);
    };
    refused("type 3000", hcb(false, "CF", 64, 3000), "type 3000");
    {
        Bytes s = framedHcb(false, "CF", 64, 8, 8e-6);
        s.set<int32_t>(272, 3);  // xunits Hz: each frame is a spectrum
        refused("type 2000 of spectra", s, "frequency (spectra)");
    }
    refused("type 2000 without a frame size", framedHcb(false, "CF", 64, 0, 0), "subsize 0");
    refused("scalar data", hcb(false, "SF", 64), "format 'SF'");
    {
        Bytes d = hcb(false, "CF", 64);
        d.set<int32_t>(12, 1);
        refused("detached header", d, "detached");
    }
    {
        Bytes v = hcb(false, "CF", 64);
        v.text(4, "VAXD");
        refused("VAX header", v, "head_rep");
    }
    {
        const std::string path = dir + "/short.cf32";
        writeFile(path, str("BLUE but short"));
        const FileMetaGuess g = guessMeta(path);
        std::string e;
        check(metaReadable(g, e) && g.source == "file extension", "a short file that starts with BLUE is not BLUE");
    }
}

// Random extended headers must not crash the parser or read outside it.
void testGarbage() {
    printf("damaged extended headers:\n");
    std::mt19937 rng(133);
    int parsed = 0;
    for (int t = 0; t < 20000; ++t) {
        std::vector<uint8_t> b(rng() % 200);
        for (auto& x : b) x = (uint8_t)rng();
        if (b.size() >= 8 && t % 2) {  // half of them with a plausible first lkey
            b[0] = (uint8_t)(8 * (1 + rng() % 8));
            b[1] = b[2] = b[3] = 0;
        }
        std::vector<blue::Keyword> k;
        std::string err;
        parsed += blue::parseKeywords(b.data(), b.size(), t % 3 == 0, k, err);
    }
    check(true, "20000 random extended headers parsed without a crash (" + std::to_string(parsed) + " accepted)");
}
}  // namespace

int main() {
    const std::string tmpDir = os::makeTempDir("wvt_blue_check_");
    if (tmpDir.empty()) {
        perror("makeTempDir");
        return 2;
    }
    testSerialize();
    testRead(tmpDir);
    testGarbage();
    if (!os::removeTree(tmpDir)) fprintf(stderr, "could not remove %s\n", tmpDir.c_str());
    printf(failures ? "\n%d FAILED\n" : "\nall passed\n", failures);
    return failures ? 1 : 0;
}
