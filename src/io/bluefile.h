#pragma once
// BLUE files (X-Midas, NeXtMidas, REDHAWK; issue #133): a 512-byte header
// control block (HCB), the samples, and an optional extended header of typed
// keywords, usually after the samples. wvt reads complex samples from type
// 1000 files (one dimension) and from type 2000 files whose frames hold time
// samples (a stream cut into frames of `subsize` samples), and writes them.
//
// Header fields used here (byte offset, type; numbers in the header's byte
// order, head_rep):
//    0 version "BLUE"     4 head_rep "EEEI"/"IEEE"   8 data_rep "EEEI"/"IEEE"
//   12 detached i32      24 ext_start i32 (512-byte blocks)  28 ext_size i32 (bytes)
//   32 data_start f64    40 data_size f64 (bytes)   48 type i32   52 format char[2]
//   56 timecode f64 (s since 1950-01-01 UTC)   160 keylength i32   164 keywords char[92]
//  256 adjunct: xstart f64, 264 xdelta f64, 272 xunits i32 (1 = seconds, 3 = Hz);
//      type 2000 also: 276 subsize i32 (elements per frame), 280 ystart f64,
//      288 ydelta f64 (frame to frame), 296 yunits i32
#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

#include "io/iq_file.h"

namespace blue {

constexpr size_t kHeaderBytes = 512;
constexpr double kEpoch1950 = -631152000.0;  // 1950-01-01 00:00 UTC in s since 1970
constexpr size_t kMaxExtBytes = 16 << 20;    // larger extended headers are not read
constexpr int32_t kUnitsNone = 0, kUnitsTime = 1, kUnitsHz = 3;  // xunits / yunits

// A keyword of the extended header, or of the header's own keyword field.
struct Keyword {
    std::string tag;
    char type = 'A';   // 'A' text; 'B' i8, 'I' i16, 'L' i32, 'X' i64, 'F' f32, 'D' f64
    std::string text;  // type 'A'
    double num = 0;    // numeric types: the first value
    // The value as a number: num, or the text parsed as one. False if neither.
    bool number(double& v) const;
};

struct Header {
    bool headBigEndian = false;  // head_rep "IEEE"
    bool dataBigEndian = false;  // data_rep "IEEE"
    int32_t detached = 0;
    int32_t extStart = 0;  // extended header position, in 512-byte blocks (0 = none)
    int32_t extSize = 0;   // extended header bytes
    double dataStart = (double)kHeaderBytes, dataSize = 0;
    int32_t type = 1000;
    char format[2] = {'C', 'F'};
    double timecode = 0;  // s since 1950-01-01 UTC; 0 = unknown
    double xstart = 0, xdelta = 0;
    int32_t xunits = kUnitsTime;
    // Type 2000 only (also written for it)
    int32_t subsize = 0;
    double ystart = 0, ydelta = 0;
    int32_t yunits = kUnitsTime;

    bool framed() const { return type / 1000 == 2; }
    std::vector<Keyword> mainKeywords;  // "TAG=value" pairs from the header's 92-byte field
    std::vector<Keyword> keywords;      // the extended header

    // The first keyword named `tag` (case ignored), extended header first.
    const Keyword* find(const std::string& tag) const;
};

// Parses a 512-byte header (keywords of the extended header not included).
// False, with err, if p does not start with a BLUE header.
bool parseHeader(const uint8_t* p, size_t n, Header& h, std::string& err);
// Parses an extended header; numbers are in the header's byte order.
bool parseKeywords(const uint8_t* p, size_t n, bool bigEndian, std::vector<Keyword>& out, std::string& err);
// Reads the header and the extended header of a file. False, with err, if
// the file is not a BLUE file; a bad extended header only logs a warning.
bool readFile(const std::string& path, Header& h, std::string& err);

// The byte where the samples end: data_start + data_size, but not past the
// extended header or `fileSize`. data_size 0 (a file whose header was never
// updated) means up to the extended header or the file end.
uint64_t dataEnd(const Header& h, uint64_t fileSize);

// Little-endian ("EEEI") header with h's fields and its mainKeywords.
std::vector<uint8_t> serializeHeader(const Header& h);
// Little-endian extended header, padded to a multiple of 8 bytes.
std::vector<uint8_t> serializeKeywords(const std::vector<Keyword>& k);
Keyword textKeyword(const std::string& tag, const std::string& text);
Keyword numberKeyword(const std::string& tag, double v);  // type 'D'

// Format code ("CF", "CI", ...) for a sample format. False for cu8, which BLUE has no code for.
bool formatCode(SampleFormat f, char code[2]);
// The sample format of a complex format code. False for scalar or other codes.
bool sampleFormat(const char code[2], SampleFormat& f);

}  // namespace blue
