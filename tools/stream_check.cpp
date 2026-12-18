// TCP stream transport self-test (issue #157). Needs no libzmq: it runs in
// every build.
//  - The hello and the frames (src/net/stream_tcp): a reader that gets the
//    bytes in any pieces gives the same messages, and rejects bad input.
//  - The TCP address (--publish, the Address field): hosts, IPv6 in [],
//    "*" to listen, the default port, and the errors.
//  - A server on the loopback with three subscribers: each gets the hello
//    and the greeting, then every message in order; a subscriber that does
//    not read loses whole messages, counted, and the others lose nothing; a
//    subscriber that leaves is noticed; the port in use; the server closes.
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

#include "net/stream_tcp.h"
#include "net/zmq_wire.h"

namespace {
int failures = 0;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}

std::vector<uint8_t> frame(const std::vector<uint8_t>& m) {
    std::vector<uint8_t> f(4 + m.size());
    const uint32_t n = (uint32_t)m.size();
    for (int i = 0; i < 4; ++i) f[i] = (uint8_t)(n >> (8 * i));
    memcpy(f.data() + 4, m.data(), m.size());
    return f;
}

std::vector<uint8_t> hello() {
    std::vector<uint8_t> h(kStreamTcpHelloBytes);
    packStreamHello(h.data());
    return h;
}

// A data message of `n` ci16 samples from `index` on; each sample is its index.
std::vector<uint8_t> dataMessage(uint64_t index, uint32_t n) {
    StreamHeader h;
    h.fmt = SampleFormat::CI16;
    h.streamId = 0x1234;
    h.count = n;
    h.index = index;
    h.rate = 1e6;
    h.fc = 100e6;
    std::vector<uint8_t> m(kStreamHeaderBytes + (size_t)n * 4);
    packStreamHeader(h, m.data());
    auto* s = (int16_t*)(m.data() + kStreamHeaderBytes);
    for (uint32_t i = 0; i < n; ++i) {
        s[2 * i] = (int16_t)(index + i);
        s[2 * i + 1] = (int16_t)~(index + i);
    }
    return m;
}

void checkHello() {
    printf("hello\n");
    std::string why;
    auto h = hello();
    check(checkStreamHello(h.data(), why), "the hello is read back");
    check(memcmp(h.data(), "WVTS", 4) == 0 && h[4] == kStreamTcpVersion, "the hello is WVTS and the version");
    h[0] = 'X';
    check(!checkStreamHello(h.data(), why) && why.find("not a wvt stream") != std::string::npos,
          "another magic is not a wvt stream");
    h = hello();
    h[4] = 9;
    check(!checkStreamHello(h.data(), why) && why.find("version 9") != std::string::npos, "another version is named");
    check(streamTcpMaxSamples(SampleFormat::CI16) == kStreamTcpMaxPayload / 4 &&
              streamTcpMaxSamples(SampleFormat::CF32) == kStreamTcpMaxPayload / 8 &&
              streamTcpMaxSamples(SampleFormat::CI16) > streamMaxSamples(SampleFormat::CI16),
          "a TCP message holds more samples than a datagram");
}

void checkFrames() {
    printf("frames\n");
    std::vector<uint8_t> bytes = hello();
    std::vector<std::vector<uint8_t>> msgs;
    for (uint32_t k = 0; k < 5; ++k) msgs.push_back(dataMessage(k * 100, 1 + k * 37));
    StreamInfo info{"sim", "a simulator"};
    StreamHeader ih;
    ih.rate = 1e6;
    msgs.push_back(packStreamInfo(ih, info));
    for (const auto& m : msgs) {
        const auto f = frame(m);
        bytes.insert(bytes.end(), f.begin(), f.end());
    }
    for (size_t piece : {(size_t)1, (size_t)3, (size_t)7, (size_t)64, bytes.size()}) {
        StreamFrameReader r;
        std::vector<std::vector<uint8_t>> got;
        std::vector<uint8_t> m;
        std::string why;
        bool bad = false;
        for (size_t at = 0; at < bytes.size(); at += piece) {
            r.feed(bytes.data() + at, std::min(piece, bytes.size() - at));
            int rc;
            while ((rc = r.next(m, why)) == 1) got.push_back(m);
            bad = bad || rc < 0;
        }
        check(!bad && got == msgs, "pieces of " + std::to_string(piece) + " bytes give the same " +
                                       std::to_string(msgs.size()) + " messages");
    }
    {
        StreamFrameReader r;
        std::vector<uint8_t> m;
        std::string why;
        auto b = hello();
        b.insert(b.end(), {0, 0, 0, 0});
        r.feed(b.data(), b.size());
        check(r.next(m, why) < 0 && why.find("frame of 0") != std::string::npos, "a frame of 0 bytes is rejected");
    }
    {
        StreamFrameReader r;
        std::vector<uint8_t> m;
        std::string why;
        auto b = hello();
        const uint32_t n = (uint32_t)kStreamTcpMaxMessage + 1;
        for (int i = 0; i < 4; ++i) b.push_back((uint8_t)(n >> (8 * i)));
        r.feed(b.data(), b.size());
        check(r.next(m, why) < 0, "a frame above the largest message is rejected before its bytes arrive");
    }
    {
        StreamFrameReader r;
        std::vector<uint8_t> m;
        std::string why;
        const char* http = "GET / HTTP/1.1\r\n\r\n";
        r.feed((const uint8_t*)http, strlen(http));
        check(r.next(m, why) < 0 && why.find("not a wvt stream") != std::string::npos,
              "another protocol is not a wvt stream");
    }
}

void checkEndpoint() {
    printf("TCP address\n");
    struct Case {
        const char* in;
        bool listen;
        bool ok;
        const char* text;
    };
    const Case cases[] = {
        {"192.168.1.5:5601", false, true, "192.168.1.5:5601"},
        {"192.168.1.5", false, true, "192.168.1.5:5600"},
        {"sdr-host.local:7000", false, true, "sdr-host.local:7000"},
        {"[::1]:5602", false, true, "[::1]:5602"},
        {"[fe80::1%en0]", false, true, "[fe80::1%en0]:5600"},
        {"  10.0.0.1:1 ", false, true, "10.0.0.1:1"},
        {"*:5600", true, true, "*:5600"},
        {":5603", true, true, "*:5603"},
        {"", true, true, "*:5600"},
        {"*:0", true, true, "*:0"},
        {"0.0.0.0:5600", true, true, "0.0.0.0:5600"},
        {"*:5600", false, false, ""},
        {"", false, false, ""},
        {"host:0", false, false, ""},
        {"host:65536", false, false, ""},
        {"host:abc", false, false, ""},
        {"host:", false, false, ""},
        {"::1", false, false, ""},
        {"[::1", false, false, ""},
        {"[]:5600", false, false, ""},
        {"[::1]x", false, false, ""},
        {"eth0;239.1.1.1", false, false, ""},
        {"a b:5600", false, false, ""},
        {"10.0.0.300", false, false, ""},
        {"10.0.1:5600", false, false, ""},
        {"1.2.3.4.5", false, false, ""},
    };
    for (const auto& c : cases) {
        TcpEndpoint e;
        std::string err;
        const bool ok = parseTcpEndpoint(c.in, c.listen, e, err);
        const std::string what = std::string("'") + c.in + "'" + (c.listen ? " (listen)" : "");
        if (c.ok) check(ok && e.text() == c.text, what + " -> " + c.text + (ok ? "" : ": " + err));
        else check(!ok && !err.empty(), what + " is rejected" + (ok ? "" : ": " + err));
    }
}

// Reads every message on a thread, and checks that the data follows on.
struct Reader {
    StreamTcpClient c;
    std::thread th;
    std::atomic<bool> quit{false};
    std::atomic<int64_t> messages{0}, samples{0}, gaps{0}, bad{0};
    std::atomic<bool> firstInfo{false};  // the first message was the info message
    std::atomic<bool> ended{false};      // the connection ended: `end` says why
    std::string end;                     // read it after stop() (the thread wrote it)

    void run() {
        std::vector<uint8_t> m;
        uint64_t expected = 0;
        bool started = false;
        while (!quit) {
            std::string why;
            const int rc = c.receive(m, 50, why);
            if (rc < 0) {
                end = why;
                ended = true;
                return;
            }
            if (rc == 0) continue;
            StreamMessage sm;
            if (!parseStreamMessage(m.data(), m.size(), sm, why)) {
                ++bad;
                continue;
            }
            if (messages == 0) firstInfo = sm.h.kind == StreamKind::Info;
            ++messages;
            if (sm.h.kind != StreamKind::Data) continue;
            if (started && sm.h.index != expected) ++gaps;
            const auto* s = (const int16_t*)sm.samples;
            for (uint32_t i = 0; i < sm.h.count; ++i)
                if (s[2 * i] != (int16_t)(sm.h.index + i)) {
                    ++bad;
                    break;
                }
            started = true;
            expected = sm.h.index + sm.h.count;
            samples += sm.h.count;
        }
    }
    void start() { th = std::thread([this] { run(); }); }
    void stop() {
        quit = true;
        if (th.joinable()) th.join();
    }
};

template <class F>
bool pollUntil(StreamTcpServer& s, F ok, double seconds) {
    const auto until = std::chrono::steady_clock::now() + std::chrono::duration<double>(seconds);
    while (std::chrono::steady_clock::now() < until) {
        if (ok()) return true;
        s.poll(5);
    }
    return ok();
}

void checkServer() {
    printf("server and subscribers\n");
    StreamTcpServer srv;
    std::string err;
    TcpEndpoint at;
    parseTcpEndpoint("127.0.0.1:0", true, at, err);
    StreamHeader ih;
    ih.rate = 1e6;
    int greeted = 0;
    srv.greeting = [&] {
        ++greeted;
        return packStreamInfo(ih, {"sim", "check"});
    };
    srv.setQueueLimit(2 << 20);
    check(srv.listen(at, err) && srv.port() > 0, "the server listens on a free port" + (err.empty() ? "" : ": " + err));
    const int port = srv.port();
    TcpEndpoint to;
    parseTcpEndpoint("127.0.0.1:" + std::to_string(port), false, to, err);

    {
        StreamTcpServer second;
        TcpEndpoint same = at;
        same.port = port;
        check(!second.listen(same, err) && err.find("in use") != std::string::npos,
              "a second server on the port: " + err);
    }

    // The subscriber that does not read connects first, so that it is the
    // first client of the list.
    StreamTcpClient stalled;
    err.clear();
    check(stalled.connect(to, 2000, err), "a subscriber connects" + (err.empty() ? "" : ": " + err));
    check(pollUntil(srv, [&] { return srv.clientCount() == 1; }, 2), "the server sees it");
    const std::string stalledPeer = srv.clients().empty() ? "" : srv.clients()[0].peer;

    Reader a, b;
    check(a.c.connect(to, 2000, err) && b.c.connect(to, 2000, err), "two more subscribers connect");
    check(pollUntil(srv, [&] { return srv.clientCount() == 3; }, 2) && greeted == 3, "each one is greeted");
    a.start();
    b.start();

    // 128 MB: more than the queue limit and the socket buffers of the
    // subscriber that does not read.
    const uint32_t n = streamTcpMaxSamples(SampleFormat::CI16);
    const int count = 512;
    for (int k = 0; k < count; ++k) {
        srv.broadcast(dataMessage((uint64_t)k * n, n), n);
        srv.poll(0);
        // Wait for the readers, not for the subscriber that does not read.
        pollUntil(srv,
                  [&] {
                      for (const auto& c : srv.clients())
                          if (c.peer != stalledPeer && c.queuedBytes > (1u << 20)) return false;
                      return true;
                  },
                  5);
    }
    srv.flush(200);
    const auto want = (int64_t)count * n;
    const auto t0 = std::chrono::steady_clock::now();
    while ((a.samples < want || b.samples < want) && std::chrono::steady_clock::now() - t0 < std::chrono::seconds(10))
        srv.poll(5);
    check(a.firstInfo && b.firstInfo, "the first message is the info message");
    check(a.samples == want && b.samples == want && a.gaps == 0 && b.gaps == 0 && a.bad == 0 && b.bad == 0,
          "the readers get all " + std::to_string(want) + " samples in order (" + std::to_string(a.samples.load()) +
              ", " + std::to_string(b.samples.load()) + ")");

    StreamTcpServer::Client sc;
    for (const auto& c : srv.clients())
        if (c.peer == stalledPeer) sc = c;
    check(sc.droppedMessages > 0 && sc.droppedSamples == sc.droppedMessages * (int64_t)n &&
              sc.queuedBytes <= (2u << 20) + kStreamTcpMaxMessage + 4,
          "the subscriber that does not read loses whole messages (" + std::to_string(sc.droppedMessages) +
              "), and its queue stays under the limit");
    for (const auto& c : srv.clients())
        if (c.peer != stalledPeer)
            check(c.droppedMessages == 0, "the reader " + c.peer + " loses nothing");

    // It reads now: the messages that it has follow on, then one gap.
    {
        std::vector<uint8_t> m;
        std::string why;
        int64_t got = 0, gaps = 0;
        uint64_t expected = 0;
        bool started = false;
        while (got < 4) {
            const int rc = stalled.receive(m, 1000, why);
            if (rc <= 0) break;
            StreamMessage sm;
            if (!parseStreamMessage(m.data(), m.size(), sm, why) || sm.h.kind != StreamKind::Data) continue;
            if (started && sm.h.index != expected) ++gaps;
            started = true;
            expected = sm.h.index + sm.h.count;
            ++got;
        }
        check(got == 4 && gaps == 0, "what it has queued is whole messages in order");
    }

    stalled.close();
    check(pollUntil(srv, [&] { return srv.clientCount() == 2; }, 3), "the server notices a subscriber that leaves");

    srv.close();
    a.stop();
    b.stop();
    // A reader stopped by quit has no reason; one that saw the close has one.
    StreamTcpClient late;
    check(!late.connect(to, 1000, err), "after close, a subscriber cannot connect: " + err);

    // A closed server ends the reader.
    StreamTcpServer s2;
    check(s2.listen(at, err), "a new server listens");
    TcpEndpoint to2;
    parseTcpEndpoint("127.0.0.1:" + std::to_string(s2.port()), false, to2, err);
    Reader r;
    check(r.c.connect(to2, 2000, err), "a subscriber connects to it");
    r.start();
    pollUntil(s2, [&] { return s2.clientCount() == 1 && r.messages >= 0; }, 2);
    s2.flush(200);
    s2.close();
    const auto t1 = std::chrono::steady_clock::now();
    while (!r.ended && std::chrono::steady_clock::now() - t1 < std::chrono::seconds(3))
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
    r.stop();  // joins: `end` is safe to read now
    check(r.ended && !r.end.empty(), "the subscriber sees the server close: " + r.end);
}

}  // namespace

int main() {
    checkHello();
    checkFrames();
    checkEndpoint();
    checkServer();
    printf("%s\n", failures ? "FAILED" : "all passed");
    return failures ? 1 : 0;
}
