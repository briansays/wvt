// common/json.h on the Rust module wvt-common::json.
#include "common/json.h"

#include <cmath>

#include "wvt_rust.h"

using rust::Op;

// The accessors stay here: they give pointers into the C++ value.
const JsonValue* JsonValue::get(const std::string& key) const {
    if (type != Type::Object) return nullptr;
    for (const auto& m : obj)
        if (m.first == key) return &m.second;
    return nullptr;
}
double JsonValue::number(const std::string& key, double def) const {
    const JsonValue* v = get(key);
    return v && v->type == Type::Number ? v->num : def;
}
std::string JsonValue::string(const std::string& key, const std::string& def) const {
    const JsonValue* v = get(key);
    return v && v->type == Type::String ? v->str : def;
}
bool JsonValue::boolean(const std::string& key, bool def) const {
    const JsonValue* v = get(key);
    return v && v->type == Type::Bool ? v->b : def;
}

bool JsonValue::integer(const std::string& key, int64_t lo, int64_t hi, int64_t def, int64_t& out) const {
    const JsonValue* v = get(key);
    if (!v) {
        out = def;
        return true;
    }
    // NaN fails the floor test, infinities the range test.
    if (v->type != Type::Number || v->num != std::floor(v->num) || v->num < (double)lo || v->num > (double)hi) return false;
    out = (int64_t)v->num;
    return true;
}

bool parseJson(const std::string& text, JsonValue& out, std::string& err) {
    out = {};
    return rust::call(Op::JsonParse, &out, err, text);
}
std::string jsonQuote(const std::string& s) { return rust::get<std::string>(Op::JsonQuote, s); }
std::string jsonNumber(double v) { return rust::get<std::string>(Op::JsonNumber, v); }
std::string jsonWrite(const JsonValue& v) { return rust::get<std::string>(Op::JsonWrite, v); }
