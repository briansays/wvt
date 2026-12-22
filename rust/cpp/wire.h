#pragma once
// The message format between C++ and Rust: the fields of a struct one after
// the other, little-endian, without names or padding. The other side is
// rust/crates/wvt-ffi/src/wire.rs; the fields must be in the same order there.
// One function for each struct does both directions.
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <type_traits>
#include <vector>

#include "common/json.h"
#include "io/bluefile.h"
#include "io/iq_file.h"
#include "io/session.h"

namespace wire {

template <class T>
struct IsVector : std::false_type {};
template <class T>
struct IsVector<std::vector<T>> : std::true_type {};

// Adds values to a message.
struct Enc {
    static constexpr bool reading = false;
    std::string b;
    void bytes(void* p, size_t n) { b.append((const char*)p, n); }
    template <class... T>
    void all(const T&... v);
};

// Takes values from a message. One that is too short is a mistake in the bridge.
struct Dec {
    static constexpr bool reading = true;
    const std::string& b;
    size_t at = 0;
    explicit Dec(const std::string& s) : b(s) {}
    void need(size_t n) const {
        if (n <= b.size() - at) return;
        fprintf(stderr, "wvt: a message from a Rust module is too short\n");
        abort();
    }
    void bytes(void* p, size_t n) {
        need(n);
        if (n) memcpy(p, b.data() + at, n);
        at += n;
    }
    template <class... T>
    void all(T&... v);
};

template <class A>
void fields(A& a, JsonValue& v);
template <class A>
void fields(A& a, JsonMember& m) { a.all(m.first, m.second); }
template <class A>
void fields(A& a, FormatParams& f) { a.all(f.fmt, f.headerBytes, f.swapIQ, f.bigEndian); }
template <class A>
void fields(A& a, blue::Keyword& k) { a.all(k.tag, k.type, k.text, k.num); }
template <class A>
void fields(A& a, blue::Header& h) {
    a.all(h.headBigEndian, h.dataBigEndian, h.detached, h.extStart, h.extSize, h.dataStart, h.dataSize, h.type, h.format,
          h.timecode, h.xstart, h.xdelta, h.xunits, h.subsize, h.ystart, h.ydelta, h.yunits, h.mainKeywords, h.keywords);
}
template <class A>
void fields(A& a, SigmfAnnotation& s) { a.all(s.start, s.count, s.fLo, s.fHi, s.label, s.comment, s.generator); }
template <class A>
void fields(A& a, FileMetaGuess& g) {
    a.all(g.dataPath, g.haveFmt, g.fmt, g.bigEndian, g.haveRate, g.rate, g.haveFc, g.fc, g.startTime, g.headerBytes, g.source,
          g.badType, g.unreadable, g.annotations, g.annotationsDropped);
}
template <class A>
void fields(A& a, PointMarker& p) { a.all(p.plot, p.t, p.f); }
template <class A>
void fields(A& a, Session::Bookmark& b) { a.all(b.name, b.t0, b.t1); }
template <class A>
void fields(A& a, Session& s) {
    a.all(s.file, s.fileRel, s.fp, s.rate, s.fc, s.seg0, s.seg1, s.t0, s.t1, s.f0, s.f1, s.relFreq, s.nfft, s.window,
          s.overlapPct, s.avg, s.maxRows, s.maxCols, s.dbMin, s.dbMax, s.autoDb, s.colormap, s.showPeak, s.leftFrac, s.specFrac,
          s.plotH, s.showOverview, s.showIQ, s.showAM, s.showFM, s.showPM, s.showAnnotations, s.autoY, s.chanEnable,
          s.chanOffset, s.chanBw, s.taps, s.decim, s.amMode, s.amSmooth, s.fmSmooth, s.pmMode, s.pmSmooth, s.fmRelative,
          s.pmDegrees, s.squelch, s.squelchDb, s.tMarkers, s.fMarkers, s.tm1, s.tm2, s.fm1, s.fm2, s.points, s.pt, s.bookmarks,
          s.analysis, s.suppress);
}

template <class A, class T>
void item(A& a, T& v) {
    if constexpr (std::is_same_v<T, bool>) {
        uint8_t x = v;
        a.bytes(&x, 1);
        if constexpr (A::reading) v = x != 0;
    } else if constexpr (std::is_integral_v<T> || std::is_enum_v<T>) {
        int64_t x;  // little-endian: every system that wvt runs on
        if constexpr (std::is_same_v<T, char>) x = (uint8_t)v;  // `char` has a sign on some systems
        else x = (int64_t)v;
        a.bytes(&x, 8);
        if constexpr (A::reading) v = (T)x;
    } else if constexpr (std::is_floating_point_v<T>) {
        double x = v;
        uint64_t bits;
        memcpy(&bits, &x, 8);
        if (std::isnan(x)) bits = 0x7ff8ull << 48;  // one NaN: equal messages have equal bytes
        a.bytes(&bits, 8);
        if constexpr (A::reading) {
            memcpy(&x, &bits, 8);
            v = (T)x;
        }
    } else if constexpr (std::is_array_v<T>) {
        for (auto& x : v) item(a, x);
    } else if constexpr (std::is_same_v<T, std::string>) {
        size_t n = v.size();
        item(a, n);
        if constexpr (A::reading) {
            a.need(n);
            v.resize(n);
        }
        a.bytes(v.data(), n);
    } else if constexpr (IsVector<T>::value) {
        size_t n = v.size();
        item(a, n);
        if constexpr (A::reading) {
            v.clear();
            for (size_t i = 0; i < n; ++i) item(a, v.emplace_back());
        } else {
            for (auto& x : v) item(a, x);
        }
    } else {
        fields(a, v);
    }
}

// The type, then only the value that it has.
template <class A>
void fields(A& a, JsonValue& v) {
    uint8_t t = (uint8_t)v.type;
    a.bytes(&t, 1);
    if constexpr (A::reading) v.type = (JsonValue::Type)t;
    switch (v.type) {
        case JsonValue::Type::Null: break;
        case JsonValue::Type::Bool: item(a, v.b); break;
        case JsonValue::Type::Number: item(a, v.num); break;
        case JsonValue::Type::String: item(a, v.str); break;
        case JsonValue::Type::Array: item(a, v.arr); break;
        case JsonValue::Type::Object: item(a, v.obj); break;
    }
}

// Writing does not change the values: other threads can read them at the same time.
template <class... T>
void Enc::all(const T&... v) { (item(*this, const_cast<T&>(v)), ...); }
template <class... T>
void Dec::all(T&... v) { (item(*this, v), ...); }

}  // namespace wire
