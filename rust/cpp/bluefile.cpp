// io/bluefile.h on the Rust module wvt-io::bluefile.
#include "io/bluefile.h"

#include "wvt_rust.h"

using rust::Op;

namespace blue {

bool Keyword::number(double& v) const {
    std::string err;
    return rust::call(Op::BlueKeywordNumber, &v, err, *this);
}

// Here, because it gives a pointer into the C++ value.
const Keyword* Header::find(const std::string& tag) const {
    const auto lower = [](std::string s) {
        for (char& c : s)
            if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
        return s;
    };
    const std::string want = lower(tag);
    for (const auto* list : {&keywords, &mainKeywords})
        for (const Keyword& k : *list)
            if (lower(k.tag) == want) return &k;
    return nullptr;
}

bool parseHeader(const uint8_t* p, size_t n, Header& h, std::string& err) {
    return rust::call(Op::BlueParseHeader, &h, err, std::string((const char*)p, n < kHeaderBytes ? n : kHeaderBytes));
}

bool parseKeywords(const uint8_t* p, size_t n, bool bigEndian, std::vector<Keyword>& out, std::string& err) {
    wire::Enc e;
    e.all(std::string((const char*)p, n), bigEndian);
    std::string answer, error;
    std::vector<Keyword> k;
    rust::callRaw(Op::BlueParseKeywords, e.b, answer);
    wire::Dec(answer).all(error, k);
    out.insert(out.end(), k.begin(), k.end());
    if (error.empty()) return true;
    err = error;
    return false;
}

bool readFile(const std::string& path, Header& h, std::string& err) { return rust::call(Op::BlueReadFile, &h, err, path); }

uint64_t dataEnd(const Header& h, uint64_t fileSize) { return rust::get<uint64_t>(Op::BlueDataEnd, h, fileSize); }

static std::vector<uint8_t> toBytes(const std::string& s) { return {s.begin(), s.end()}; }
std::vector<uint8_t> serializeHeader(const Header& h) { return toBytes(rust::get<std::string>(Op::BlueSerializeHeader, h)); }
std::vector<uint8_t> serializeKeywords(const std::vector<Keyword>& k) {
    return toBytes(rust::get<std::string>(Op::BlueSerializeKeywords, k));
}

Keyword textKeyword(const std::string& tag, const std::string& text) { return {tag, 'A', text, 0}; }
Keyword numberKeyword(const std::string& tag, double v) { return {tag, 'D', {}, v}; }

bool formatCode(SampleFormat f, char code[2]) {
    uint8_t c[2];
    std::string err;
    if (!rust::call(Op::BlueFormatCode, &c, err, f)) return false;
    code[0] = (char)c[0];
    code[1] = (char)c[1];
    return true;
}
bool sampleFormat(const char code[2], SampleFormat& f) {
    const uint8_t c[2] = {(uint8_t)code[0], (uint8_t)code[1]};
    std::string err;
    return rust::call(Op::BlueSampleFormat, &f, err, c);
}

}  // namespace blue
