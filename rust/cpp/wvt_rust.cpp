#include "wvt_rust.h"

#include <cstdio>
#include <cstdlib>

#include "common/log.h"

namespace rust {

static void logLine(int32_t level, const uint8_t* part, size_t partLen, const uint8_t* text, size_t textLen) {
    const LogLevel l = (LogLevel)level;
    if (!logEnabled(l)) return;
    const std::string p((const char*)part, partLen);
    logWrite(l, p.c_str(), "%.*s", (int)textLen, (const char*)text);
}

void init() {
    static const bool done = (wvt_rust_set_log(logLine), true);
    (void)done;
}

std::string take(WvtBuf b) {
    std::string s;
    if (b.len > 1) s.assign((const char*)b.data + 1, b.len - 1);
    if (b.data) wvt_rust_free(b);
    return s;
}

bool callRaw(Op op, const std::string& request, std::string& answer) {
    init();
    const WvtBuf r = wvt_rust_call((uint32_t)op, (const uint8_t*)request.data(), request.size());
    const uint8_t outcome = r.data[0];
    answer.assign((const char*)r.data + 1, r.len - 1);
    wvt_rust_free(r);
    if (outcome > 1) {
        fprintf(stderr, "wvt: internal error: %s\n", answer.c_str());
        abort();
    }
    return outcome == 0;
}

}  // namespace rust
