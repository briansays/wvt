#include "io/bluefile.h"

#include <algorithm>
#include <cctype>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>

#include "common/log.h"
#include "common/os.h"

namespace blue {
namespace {

// Field offsets in the header control block.
enum : size_t {
    kVersion = 0, kHeadRep = 4, kDataRep = 8, kDetached = 12, kExtStart = 24, kExtSize = 28,
    kDataStart = 32, kDataSize = 40, kType = 48, kFormat = 52, kTimecode = 56,
    kKeyLength = 160, kKeywords = 164, kKeywordsMax = 92, kXstart = 256, kXdelta = 264, kXunits = 272,
    kSubsize = 276, kYstart = 280, kYdelta = 288, kYunits = 296,
};

bool hostBigEndian() {
    const uint16_t one = 1;
    uint8_t b;
    memcpy(&b, &one, 1);
    return b == 0;
}

template <class T>
T get(const uint8_t* p, bool bigEndian) {
    uint8_t b[sizeof(T)];
    memcpy(b, p, sizeof(T));
    if (bigEndian != hostBigEndian()) std::reverse(b, b + sizeof(T));
    T v;
    memcpy(&v, b, sizeof(T));
    return v;
}

template <class T>
void put(std::vector<uint8_t>& out, size_t at, T v) {  // little-endian
    uint8_t b[sizeof(T)];
    memcpy(b, &v, sizeof(T));
    if (hostBigEndian()) std::reverse(b, b + sizeof(T));
    memcpy(out.data() + at, b, sizeof(T));
}

template <class T>
void append(std::vector<uint8_t>& out, T v) {
    out.resize(out.size() + sizeof(T));
    put(out, out.size() - sizeof(T), v);
}

bool rep(const uint8_t* p, bool& bigEndian) {
    if (memcmp(p, "EEEI", 4) == 0) bigEndian = false;
    else if (memcmp(p, "IEEE", 4) == 0) bigEndian = true;
    else return false;
    return true;
}

std::string upper(std::string s) {
    for (auto& c : s) c = (char)std::toupper((unsigned char)c);
    return s;
}

// "TAG=value\0TAG=value..." from the header's keyword field.
void parseMainKeywords(const uint8_t* p, size_t n, std::vector<Keyword>& out) {
    std::string s((const char*)p, n);
    size_t i = 0;
    while (i < s.size()) {
        size_t e = s.find('\0', i);
        if (e == std::string::npos) e = s.size();
        const std::string kv = s.substr(i, e - i);
        if (const size_t eq = kv.find('='); eq != std::string::npos && eq > 0) out.push_back(textKeyword(kv.substr(0, eq), kv.substr(eq + 1)));
        i = e + 1;
    }
}

int seek64(FILE* f, uint64_t at) {
#ifdef _WIN32
    return _fseeki64(f, (long long)at, SEEK_SET);
#else
    return fseeko(f, (off_t)at, SEEK_SET);
#endif
}

}  // namespace

bool Keyword::number(double& v) const {
    if (type != 'A') {
        v = num;
        return std::isfinite(v);
    }
    const char* s = text.c_str();
    char* end = nullptr;
    v = strtod(s, &end);
    if (end == s) return false;
    while (*end && std::isspace((unsigned char)*end)) ++end;
    return *end == '\0' && std::isfinite(v);
}

const Keyword* Header::find(const std::string& tag) const {
    const std::string t = upper(tag);
    for (const auto* list : {&keywords, &mainKeywords})
        for (const auto& k : *list)
            if (upper(k.tag) == t) return &k;
    return nullptr;
}

bool parseHeader(const uint8_t* p, size_t n, Header& h, std::string& err) {
    h = Header{};
    if (n < kHeaderBytes || memcmp(p + kVersion, "BLUE", 4) != 0) {
        err = "not a BLUE file";
        return false;
    }
    if (!rep(p + kHeadRep, h.headBigEndian)) {
        err = "BLUE header: unknown head_rep '" + std::string((const char*)p + kHeadRep, 4) + "'";
        return false;
    }
    if (!rep(p + kDataRep, h.dataBigEndian)) {
        err = "BLUE header: unknown data_rep '" + std::string((const char*)p + kDataRep, 4) + "'";
        return false;
    }
    const bool be = h.headBigEndian;
    h.detached = get<int32_t>(p + kDetached, be);
    h.extStart = get<int32_t>(p + kExtStart, be);
    h.extSize = get<int32_t>(p + kExtSize, be);
    h.dataStart = get<double>(p + kDataStart, be);
    h.dataSize = get<double>(p + kDataSize, be);
    h.type = get<int32_t>(p + kType, be);
    memcpy(h.format, p + kFormat, 2);
    h.timecode = get<double>(p + kTimecode, be);
    h.xstart = get<double>(p + kXstart, be);
    h.xdelta = get<double>(p + kXdelta, be);
    h.xunits = get<int32_t>(p + kXunits, be);
    if (h.framed()) {
        h.subsize = get<int32_t>(p + kSubsize, be);
        h.ystart = get<double>(p + kYstart, be);
        h.ydelta = get<double>(p + kYdelta, be);
        h.yunits = get<int32_t>(p + kYunits, be);
    }
    if (!std::isfinite(h.dataStart) || h.dataStart < 0 || h.dataStart > 1e18 || !std::isfinite(h.dataSize) ||
        h.dataSize < 0 || h.dataSize > 1e18) {
        err = "BLUE header: bad data_start or data_size";
        return false;
    }
    if (h.extStart < 0 || h.extSize < 0) h.extStart = h.extSize = 0;
    if (!std::isfinite(h.timecode)) h.timecode = 0;
    const int32_t keyLen = std::clamp<int32_t>(get<int32_t>(p + kKeyLength, be), 0, (int32_t)kKeywordsMax);
    parseMainKeywords(p + kKeywords, (size_t)keyLen, h.mainKeywords);
    return true;
}

bool parseKeywords(const uint8_t* p, size_t n, bool bigEndian, std::vector<Keyword>& out, std::string& err) {
    // Each record: lkey i32 (record bytes, a multiple of 8), lext i16 (record
    // bytes that are not the value), ltag i8, type char, value, tag, padding.
    size_t i = 0;
    while (i + 8 <= n) {
        const int32_t lkey = get<int32_t>(p + i, bigEndian);
        const int16_t lext = get<int16_t>(p + i + 4, bigEndian);
        const int ltag = p[i + 6] < 0x80 ? (int)p[i + 6] : (int)p[i + 6] - 256;  // an i8
        const char type = (char)p[i + 7];
        if (lkey == 0) break;  // zero padding after the last record
        if (lkey < 8 || (size_t)lkey > n - i || lext < 8 || lext > lkey || ltag < 0 || 8 + (lkey - lext) + ltag > lkey) {
            err = "BLUE extended header: bad keyword record at byte " + std::to_string(i);
            return false;
        }
        const size_t ldata = (size_t)(lkey - lext);
        const uint8_t* v = p + i + 8;
        Keyword k;
        k.tag.assign((const char*)v + ldata, (size_t)ltag);
        k.type = type;
        bool ok = true;
        switch (type) {
            case 'A': k.text.assign((const char*)v, ldata); break;
            case 'B': ok = ldata >= 1; if (ok) k.num = (int8_t)v[0]; break;
            case 'O': ok = ldata >= 1; if (ok) k.num = v[0]; break;
            case 'I': ok = ldata >= 2; if (ok) k.num = get<int16_t>(v, bigEndian); break;
            case 'L': ok = ldata >= 4; if (ok) k.num = get<int32_t>(v, bigEndian); break;
            case 'X': ok = ldata >= 8; if (ok) k.num = (double)get<int64_t>(v, bigEndian); break;
            case 'F': ok = ldata >= 4; if (ok) k.num = get<float>(v, bigEndian); break;
            case 'D': ok = ldata >= 8; if (ok) k.num = get<double>(v, bigEndian); break;
            default: ok = false;  // other types are skipped
        }
        if (ok) {
            while (!k.text.empty() && k.text.back() == '\0') k.text.pop_back();
            out.push_back(std::move(k));
        }
        i += (size_t)lkey;
    }
    return true;
}

bool readFile(const std::string& path, Header& h, std::string& err) {
    FILE* f = os::openFile(path, "rb");
    if (!f) {
        err = "cannot open '" + path + "'";
        return false;
    }
    uint8_t hcb[kHeaderBytes];
    const size_t got = fread(hcb, 1, sizeof hcb, f);
    if (!parseHeader(hcb, got, h, err)) {
        fclose(f);
        return false;
    }
    if (h.extStart > 0 && h.extSize > 0) {
        std::string kerr;
        if ((size_t)h.extSize > kMaxExtBytes) {
            kerr = "extended header of " + std::to_string(h.extSize) + " bytes is too large";
        } else {
            std::vector<uint8_t> ext((size_t)h.extSize);
            if (seek64(f, (uint64_t)h.extStart * kHeaderBytes) != 0 || fread(ext.data(), 1, ext.size(), f) != ext.size())
                kerr = "extended header is past the end of the file";
            else
                parseKeywords(ext.data(), ext.size(), h.headBigEndian, h.keywords, kerr);
        }
        if (!kerr.empty()) LOG_WARN("file", "%s: BLUE %s; its keywords were not all read", path.c_str(), kerr.c_str());
    }
    fclose(f);
    return true;
}

uint64_t dataEnd(const Header& h, uint64_t fileSize) {
    uint64_t end = fileSize;
    if (h.extStart > 0 && h.extSize > 0) end = std::min(end, (uint64_t)h.extStart * kHeaderBytes);
    if (h.dataSize > 0) end = std::min(end, (uint64_t)h.dataStart + (uint64_t)h.dataSize);
    return end;
}

std::vector<uint8_t> serializeHeader(const Header& h) {
    std::vector<uint8_t> b(kHeaderBytes, 0);
    memcpy(b.data() + kVersion, "BLUE", 4);
    memcpy(b.data() + kHeadRep, "EEEI", 4);
    memcpy(b.data() + kDataRep, "EEEI", 4);
    put<int32_t>(b, kDetached, h.detached);
    put<int32_t>(b, kExtStart, h.extStart);
    put<int32_t>(b, kExtSize, h.extSize);
    put<double>(b, kDataStart, h.dataStart);
    put<double>(b, kDataSize, h.dataSize);
    put<int32_t>(b, kType, h.type);
    memcpy(b.data() + kFormat, h.format, 2);
    put<double>(b, kTimecode, h.timecode);
    std::string keys;
    for (const auto& k : h.mainKeywords) {
        const std::string kv = k.tag + "=" + (k.type == 'A' ? k.text : std::to_string(k.num));
        if (keys.size() + kv.size() + 1 > kKeywordsMax) break;
        keys += kv + '\0';
    }
    put<int32_t>(b, kKeyLength, (int32_t)keys.size());
    memcpy(b.data() + kKeywords, keys.data(), keys.size());
    put<double>(b, kXstart, h.xstart);
    put<double>(b, kXdelta, h.xdelta);
    put<int32_t>(b, kXunits, h.xunits);
    if (h.framed()) {
        put<int32_t>(b, kSubsize, h.subsize);
        put<double>(b, kYstart, h.ystart);
        put<double>(b, kYdelta, h.ydelta);
        put<int32_t>(b, kYunits, h.yunits);
    }
    return b;
}

std::vector<uint8_t> serializeKeywords(const std::vector<Keyword>& keys) {
    std::vector<uint8_t> out;
    for (const auto& k : keys) {
        std::vector<uint8_t> v;
        if (k.type == 'A') v.assign(k.text.begin(), k.text.end());
        else append<double>(v, k.num);
        const std::string tag = k.tag.substr(0, 127);
        size_t lkey = 8 + v.size() + tag.size();
        lkey += (8 - lkey % 8) % 8;
        if (lkey - v.size() > 32767) continue;  // lext is an i16
        append<int32_t>(out, (int32_t)lkey);
        append<int16_t>(out, (int16_t)(lkey - v.size()));
        out.push_back((uint8_t)tag.size());
        out.push_back((uint8_t)(k.type == 'A' ? 'A' : 'D'));
        out.insert(out.end(), v.begin(), v.end());
        out.insert(out.end(), tag.begin(), tag.end());
        out.resize(out.size() + (lkey - 8 - v.size() - tag.size()), 0);
    }
    return out;
}

Keyword textKeyword(const std::string& tag, const std::string& text) {
    Keyword k;
    k.tag = tag;
    k.type = 'A';
    k.text = text;
    return k;
}

Keyword numberKeyword(const std::string& tag, double v) {
    Keyword k;
    k.tag = tag;
    k.type = 'D';
    k.num = v;
    return k;
}

bool formatCode(SampleFormat f, char code[2]) {
    code[0] = 'C';
    switch (f) {
        case SampleFormat::CI8: code[1] = 'B'; return true;
        case SampleFormat::CI16: code[1] = 'I'; return true;
        case SampleFormat::CI32: code[1] = 'L'; return true;
        case SampleFormat::CF32: code[1] = 'F'; return true;
        case SampleFormat::CF64: code[1] = 'D'; return true;
        default: return false;
    }
}

bool sampleFormat(const char code[2], SampleFormat& f) {
    if (code[0] != 'C') return false;
    switch (code[1]) {
        case 'B': f = SampleFormat::CI8; return true;
        case 'I': f = SampleFormat::CI16; return true;
        case 'L': f = SampleFormat::CI32; return true;
        case 'F': f = SampleFormat::CF32; return true;
        case 'D': f = SampleFormat::CF64; return true;
        default: return false;
    }
}

}  // namespace blue
