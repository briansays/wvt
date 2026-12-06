#include "io/sigmf_annotate.h"

#include <algorithm>
#include <cerrno>
#include <cmath>
#include <cstdio>
#include <fstream>
#include <sstream>

#include "common/json.h"
#include "common/log.h"
#include "common/os.h"

namespace {

bool endsWith(const std::string& s, const std::string& e) {
    return s.size() >= e.size() && s.compare(s.size() - e.size(), e.size(), e) == 0;
}

// v as JSON: objects and arrays down to `depth` levels with one member or
// item on each line, deeper ones on one line (as wvt writes SigMF metadata).
void writeIndented(const JsonValue& v, int depth, int indent, std::string& out) {
    using T = JsonValue::Type;
    const bool obj = v.type == T::Object, arr = v.type == T::Array;
    if (depth <= 0 || (!obj && !arr) || (obj ? v.obj.empty() : v.arr.empty())) {
        out += jsonWrite(v);
        return;
    }
    const std::string pad((size_t)indent + 2, ' ');
    out += obj ? "{\n" : "[\n";
    const size_t n = obj ? v.obj.size() : v.arr.size();
    for (size_t i = 0; i < n; ++i) {
        out += pad;
        if (obj) {
            out += jsonQuote(v.obj[i].first) + ": ";
            writeIndented(v.obj[i].second, depth - 1, indent + 2, out);
        } else {
            writeIndented(v.arr[i], depth - 1, indent + 2, out);
        }
        out += i + 1 < n ? ",\n" : "\n";
    }
    out += std::string((size_t)indent, ' ') + (obj ? "}" : "]");
}

JsonValue annotationJson(const SigmfAnnotation& a, const std::string& generator) {
    std::string j = "{\"core:sample_start\": " + std::to_string(a.start);
    if (a.count >= 0) j += ", \"core:sample_count\": " + std::to_string(a.count);
    if (std::isfinite(a.fLo) && std::isfinite(a.fHi))
        j += ", \"core:freq_lower_edge\": " + jsonNumber(a.fLo) + ", \"core:freq_upper_edge\": " + jsonNumber(a.fHi);
    if (!a.label.empty()) j += ", \"core:label\": " + jsonQuote(a.label);
    if (!a.comment.empty()) j += ", \"core:comment\": " + jsonQuote(a.comment);
    j += ", \"core:generator\": " + jsonQuote(generator) + "}";
    JsonValue v;
    std::string err;
    if (!parseJson(j, v, err)) LOG_ERROR("file", "annotation is not JSON: %s", err.c_str());
    return v;
}

}  // namespace

std::string sigmfMetaPath(const std::string& p) {
    if (endsWith(p, ".sigmf-meta")) return p;
    if (endsWith(p, ".sigmf-data")) return p.substr(0, p.size() - 4) + "meta";
    return {};
}

bool sigmfReplaceAnnotations(const std::string& metaPath, const std::string& generator,
                             const std::vector<SigmfAnnotation>& add, int& removed, std::string& err) {
    removed = 0;
    std::ifstream in(metaPath);
    if (!in) {
        err = "cannot read " + metaPath + ": " + errnoText(errno);
        return false;
    }
    std::stringstream ss;
    ss << in.rdbuf();
    // Close before the replace below: Windows cannot replace an open file.
    in.close();
    JsonValue meta;
    if (!parseJson(ss.str(), meta, err)) {
        err = metaPath + " is not valid JSON: " + err;
        return false;
    }
    if (meta.type != JsonValue::Type::Object) {
        err = metaPath + " is not a SigMF metadata object";
        return false;
    }
    JsonValue* anns = nullptr;
    for (JsonMember& m : meta.obj)
        if (m.first == "annotations") anns = &m.second;
    if (!anns) {
        meta.obj.push_back({"annotations", JsonValue{}});
        anns = &meta.obj.back().second;
    }
    if (anns->type != JsonValue::Type::Array) {
        if (!anns->isNull()) {
            err = metaPath + ": \"annotations\" is not an array";
            return false;
        }
        anns->type = JsonValue::Type::Array;
    }
    std::vector<JsonValue> keep;
    for (JsonValue& a : anns->arr) {
        if (a.type == JsonValue::Type::Object && a.string("core:generator") == generator) ++removed;
        else keep.push_back(std::move(a));
    }
    for (const SigmfAnnotation& a : add) keep.push_back(annotationJson(a, generator));
    // SigMF wants the annotations in sample_start order; one without a start goes first.
    std::stable_sort(keep.begin(), keep.end(), [](const JsonValue& x, const JsonValue& y) {
        return x.number("core:sample_start", -1) < y.number("core:sample_start", -1);
    });
    anns->arr = std::move(keep);

    std::string text;
    writeIndented(meta, 2, 0, text);
    text += '\n';
    const std::string tmp = metaPath + ".tmp";
    FILE* f = os::openFile(tmp, "wb");
    if (!f) {
        err = "cannot write " + tmp + ": " + errnoText(errno);
        return false;
    }
    const bool ok = fwrite(text.data(), 1, text.size(), f) == text.size();
    if (fclose(f) != 0 || !ok || !os::replaceFile(tmp, metaPath)) {
        err = "cannot write " + metaPath + ": " + errnoText(errno);
        os::removeFile(tmp);
        return false;
    }
    return true;
}
