// libFuzzer target: the TCP transport of the wvt stream (issue #157). A
// subscriber reads whatever the server it connects to sends, so the frame
// reader must reject all bad input; every message it gives is inside the
// limits. The same input is also given to the TCP address parser (the
// Address field, --publish, --device zmq:).
#include <cstdint>
#include <string>
#include <vector>

#include "net/stream_tcp.h"

extern "C" int LLVMFuzzerTestOneInput(const uint8_t* data, size_t size) {
    // Fed in two pieces at a point that the input chooses.
    StreamFrameReader r;
    const size_t cut = size ? data[0] % (size + 1) : 0;
    r.feed(data, cut);
    r.feed(data + cut, size - cut);
    std::vector<uint8_t> m;
    std::string why;
    int rc;
    size_t total = 0;
    while ((rc = r.next(m, why)) == 1) {
        if (m.empty() || m.size() > kStreamTcpMaxMessage) __builtin_trap();
        total += m.size() + 4;
        StreamMessage sm;
        parseStreamMessage(m.data(), m.size(), sm, why);
    }
    if (total > size) __builtin_trap();
    for (bool listen : {false, true}) {
        TcpEndpoint e;
        if (parseTcpEndpoint(std::string((const char*)data, size), listen, e, why)) {
            TcpEndpoint again;
            if (!parseTcpEndpoint(e.text(), listen, again, why) || again.text() != e.text()) __builtin_trap();
        }
    }
    return 0;
}
