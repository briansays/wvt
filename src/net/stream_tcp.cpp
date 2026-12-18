#include "net/stream_tcp.h"

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#else
#include <arpa/inet.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cstring>
#include <deque>
#include <string>
#include <system_error>

namespace {

constexpr char kHelloMagic[4] = {'W', 'V', 'T', 'S'};
constexpr int kSocketBuffer = 4 << 20;  // the send / receive buffer, if the system allows it

using clk = std::chrono::steady_clock;

#ifdef _WIN32
using sock_t = SOCKET;
const sock_t kBad = INVALID_SOCKET;
int lastError() { return WSAGetLastError(); }
bool wouldBlock(int e) { return e == WSAEWOULDBLOCK || e == WSAEINTR; }
bool inProgress(int e) { return e == WSAEWOULDBLOCK || e == WSAEINPROGRESS; }
bool addrInUse(int e) { return e == WSAEADDRINUSE; }
void closeSock(sock_t s) { closesocket(s); }
int pollSocks(WSAPOLLFD* p, size_t n, int ms) { return WSAPoll(p, (ULONG)n, ms); }
using pollfd_t = WSAPOLLFD;
std::string errText(int e) {
    char buf[256] = {0};
    FormatMessageA(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, nullptr, (DWORD)e, 0, buf, sizeof buf, nullptr);
    std::string s(buf);
    while (!s.empty() && (s.back() == '\n' || s.back() == '\r' || s.back() == '.')) s.pop_back();
    return s.empty() ? "error " + std::to_string(e) : s;
}
constexpr int kSendFlags = 0;
bool wsaUp() {
    WSADATA wsa;
    return WSAStartup(MAKEWORD(2, 2), &wsa) == 0;
}
void wsaDown() { WSACleanup(); }
#else
using sock_t = int;
const sock_t kBad = -1;
int lastError() { return errno; }
bool wouldBlock(int e) { return e == EAGAIN || e == EWOULDBLOCK || e == EINTR; }
bool inProgress(int e) { return e == EINPROGRESS || e == EINTR; }
bool addrInUse(int e) { return e == EADDRINUSE; }
void closeSock(sock_t s) { ::close(s); }
int pollSocks(struct pollfd* p, size_t n, int ms) { return ::poll(p, (nfds_t)n, ms); }
using pollfd_t = struct pollfd;
std::string errText(int e) { return std::system_category().message(e); }  // thread-safe, unlike strerror
#ifdef MSG_NOSIGNAL
constexpr int kSendFlags = MSG_NOSIGNAL;
#else
constexpr int kSendFlags = 0;
#endif
bool wsaUp() { return true; }
void wsaDown() {}
#endif

sock_t S(intptr_t v) { return (sock_t)v; }
intptr_t I(sock_t s) { return s == kBad ? -1 : (intptr_t)s; }

bool setNonBlocking(sock_t s) {
#ifdef _WIN32
    u_long on = 1;
    return ioctlsocket(s, FIONBIO, &on) == 0;
#else
    const int fl = fcntl(s, F_GETFL, 0);
    return fl >= 0 && fcntl(s, F_SETFL, fl | O_NONBLOCK) == 0;
#endif
}

// Options of a connected socket: no Nagle delay (the messages are already
// large), big buffers, and no SIGPIPE when the peer is gone.
void tuneStream(sock_t s) {
    const int on = 1, buf = kSocketBuffer;
    setsockopt(s, IPPROTO_TCP, TCP_NODELAY, (const char*)&on, sizeof on);
    setsockopt(s, SOL_SOCKET, SO_SNDBUF, (const char*)&buf, sizeof buf);
    setsockopt(s, SOL_SOCKET, SO_RCVBUF, (const char*)&buf, sizeof buf);
#ifdef SO_NOSIGPIPE
    setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &on, sizeof on);
#endif
}

std::string peerText(const sockaddr* sa, socklen_t len) {
    char host[NI_MAXHOST] = {0}, serv[NI_MAXSERV] = {0};
    if (getnameinfo(sa, len, host, sizeof host, serv, sizeof serv, NI_NUMERICHOST | NI_NUMERICSERV) != 0) return "?";
    const std::string h = host;
    return (h.find(':') != std::string::npos ? "[" + h + "]" : h) + ":" + serv;
}

void put32(uint8_t* p, uint32_t v) {
    for (int i = 0; i < 4; ++i) p[i] = (uint8_t)(v >> (8 * i));
}
uint32_t get32(const uint8_t* p) {
    uint32_t v = 0;
    for (int i = 0; i < 4; ++i) v |= (uint32_t)p[i] << (8 * i);
    return v;
}

bool isDigits(const std::string& s) {
    if (s.empty() || s.size() > 5) return false;
    for (char c : s)
        if (c < '0' || c > '9') return false;
    return true;
}

}  // namespace

uint32_t streamTcpMaxSamples(SampleFormat f) {
    const int bps = streamBytesPerSample(f);
    return bps ? (uint32_t)(kStreamTcpMaxPayload / bps) : 0;
}

void packStreamHello(uint8_t* out) {
    memset(out, 0, kStreamTcpHelloBytes);
    memcpy(out, kHelloMagic, 4);
    out[4] = kStreamTcpVersion;
}

bool checkStreamHello(const uint8_t* p, std::string& why) {
    if (memcmp(p, kHelloMagic, 4) != 0) {
        why = "not a wvt stream (the server did not send the wvt hello)";
        return false;
    }
    if (p[4] != kStreamTcpVersion) {
        why = "transport version " + std::to_string(p[4]) + " (this wvt reads version " +
              std::to_string(kStreamTcpVersion) + ")";
        return false;
    }
    return true;
}

// ---------------------------------------------------------------------------
// StreamFrameReader

void StreamFrameReader::feed(const uint8_t* p, size_t n) {
    if (!n) return;
    // Drop what was read before, when it is most of the buffer.
    if (at_ > 0 && at_ * 2 >= buf_.size()) {
        buf_.erase(buf_.begin(), buf_.begin() + (std::ptrdiff_t)at_);
        at_ = 0;
    }
    buf_.insert(buf_.end(), p, p + n);
}

int StreamFrameReader::next(std::vector<uint8_t>& msg, std::string& why) {
    const size_t have = buf_.size() - at_;
    const uint8_t* p = buf_.data() + at_;
    if (!hello_) {
        if (have < kStreamTcpHelloBytes) return 0;
        if (!checkStreamHello(p, why)) return -1;
        hello_ = true;
        at_ += kStreamTcpHelloBytes;
        return next(msg, why);
    }
    if (have < 4) return 0;
    const uint32_t len = get32(p);
    if (len == 0 || len > kStreamTcpMaxMessage) {
        why = "a frame of " + std::to_string(len) + " bytes (at most " + std::to_string(kStreamTcpMaxMessage) + ")";
        return -1;
    }
    if (have - 4 < len) return 0;
    msg.assign(p + 4, p + 4 + len);
    at_ += 4 + (size_t)len;
    return 1;
}

void StreamFrameReader::reset() {
    buf_.clear();
    at_ = 0;
    hello_ = false;
}

// ---------------------------------------------------------------------------
// TcpEndpoint

std::string TcpEndpoint::text() const {
    const std::string h = host.empty() ? "*" : host.find(':') != std::string::npos ? "[" + host + "]" : host;
    return h + ":" + std::to_string(port);
}

bool parseTcpEndpoint(const std::string& in, bool listen, TcpEndpoint& e, std::string& err) {
    const size_t a = in.find_first_not_of(" \t");
    const size_t b = in.find_last_not_of(" \t");
    const std::string s = a == std::string::npos ? std::string() : in.substr(a, b - a + 1);
    e = TcpEndpoint{};
    std::string host, port;
    if (!s.empty() && s[0] == '[') {
        const size_t close = s.find(']');
        if (close == std::string::npos) {
            err = "'" + s + "': no ] after the IPv6 address";
            return false;
        }
        host = s.substr(1, close - 1);
        const std::string rest = s.substr(close + 1);
        if (!rest.empty()) {
            if (rest[0] != ':') {
                err = "'" + s + "': expected :PORT after ]";
                return false;
            }
            port = rest.substr(1);
            if (port.empty()) {
                err = "'" + s + "': no port after :";
                return false;
            }
        }
        if (host.empty()) {
            err = "'" + s + "': no address in []";
            return false;
        }
    } else {
        const size_t colon = s.rfind(':');
        if (colon != std::string::npos && s.find(':') != colon) {
            err = "'" + s + "': put an IPv6 address in [], for example [::1]:5600";
            return false;
        }
        host = colon == std::string::npos ? s : s.substr(0, colon);
        if (colon != std::string::npos) {
            port = s.substr(colon + 1);
            if (port.empty()) {
                err = "'" + s + "': no port after :";
                return false;
            }
        }
    }
    if (host == "*") host.clear();
    // All digits and dots: an IPv4 address, not a host name (10.0.0.300).
    if (!host.empty() && host.find_first_not_of("0123456789.") == std::string::npos) {
        int parts = 0;
        bool ok = true;
        size_t i = 0;
        while (ok && i <= host.size()) {
            const size_t j = std::min(host.find('.', i), host.size());
            const std::string part = host.substr(i, j - i);
            ok = !part.empty() && part.size() <= 3 && std::stoi(part) <= 255;
            ++parts;
            i = j + 1;
        }
        if (!ok || parts != 4) {
            err = "'" + s + "': " + host + " is not an IPv4 address";
            return false;
        }
    }
    for (char c : host)
        if ((unsigned char)c <= ' ' || c == '/' || c == ';' || c == '[' || c == ']') {
            err = "'" + s + "': not a host name or address";
            return false;
        }
    if (host.empty() && !listen) {
        err = s.empty() ? "no address: HOST:PORT of the publisher" : "'" + s + "': no host (HOST:PORT of the publisher)";
        return false;
    }
    if (!port.empty()) {
        const int p = isDigits(port) ? std::stoi(port) : -1;
        if (p < 0 || p > 65535 || (p == 0 && !listen)) {
            err = "'" + s + "': the port must be 1 to 65535";
            return false;
        }
        e.port = p;
    }
    e.host = host;
    return true;
}

namespace {
// A UDP address of the built-in format: "udp://...", "iface;group", or a
// multicast group. `rest` is the address without the scheme.
bool isUdpAddress(const std::string& s, std::string& rest) {
    rest = s;
    if (s.rfind("udp://", 0) == 0) {
        rest = s.substr(6);
        return true;
    }
    StreamAddress a;
    std::string why;
    return s.find(';') != std::string::npos || (parseStreamAddress(s, a, why) && a.multicast);
}
}  // namespace

bool checkBuiltinAddress(const std::string& in, std::string& why) {
    std::string rest;
    if (isUdpAddress(in, rest)) {
        StreamAddress a;
        return parseStreamAddress(rest, a, why);
    }
    TcpEndpoint e;
    return parseTcpEndpoint(in.rfind("tcp://", 0) == 0 ? in.substr(6) : in, false, e, why);
}

std::string defaultPublishAddress(const std::string& zmqAddress) {
    std::string rest, why;
    if (!zmqAddress.empty() && isUdpAddress(zmqAddress, rest)) return zmqAddress;
    TcpEndpoint e;
    const std::string t = zmqAddress.rfind("tcp://", 0) == 0 ? zmqAddress.substr(6) : zmqAddress;
    if (t.empty() || !parseTcpEndpoint(t, true, e, why)) return "*:" + std::to_string(kStreamDefaultPort);
    return "*:" + std::to_string(e.port);
}

// ---------------------------------------------------------------------------
// StreamTcpServer

struct StreamTcpServer::Conn {
    sock_t sock = kBad;
    std::string peer;
    clk::time_point since;
    struct Item {
        std::shared_ptr<const std::vector<uint8_t>> buf;
    };
    std::deque<Item> queue;
    size_t off = 0;  // bytes of queue.front() already sent
    size_t queued = 0;
    int64_t messages = 0, droppedMessages = 0, droppedSamples = 0;
    bool dead = false;
};

StreamTcpServer::StreamTcpServer() = default;

StreamTcpServer::~StreamTcpServer() { close(); }

bool StreamTcpServer::listening() const { return listen_ != -1; }
int StreamTcpServer::port() const { return port_; }

bool StreamTcpServer::listen(const TcpEndpoint& at, std::string& err) {
    close();
    if (!wsaUp()) {
        err = "cannot start Winsock";
        return false;
    }
    wsa_ = true;
    addrinfo hints{};
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_flags = AI_PASSIVE | AI_NUMERICSERV;
    hints.ai_family = AF_UNSPEC;
    addrinfo* res = nullptr;
    const std::string portText = std::to_string(at.port);
    if (const int rc = getaddrinfo(at.any() ? nullptr : at.host.c_str(), portText.c_str(), &hints, &res); rc != 0) {
        err = "cannot listen on " + at.text() + ": " + gai_strerror(rc);
        close();
        return false;
    }
    // Any address: IPv6 first, which also takes IPv4 where the system allows
    // (dual stack); else the first address that works.
    std::vector<addrinfo*> order;
    for (addrinfo* r = res; r; r = r->ai_next)
        if (r->ai_family == AF_INET6) order.push_back(r);
    for (addrinfo* r = res; r; r = r->ai_next)
        if (r->ai_family != AF_INET6) order.push_back(r);
    int lastErr = 0;
    sock_t s = kBad;
    for (addrinfo* r : order) {
        s = socket(r->ai_family, r->ai_socktype, r->ai_protocol);
        if (s == kBad) {
            lastErr = lastError();
            continue;
        }
        const int on = 1, off = 0;
#ifdef _WIN32
        setsockopt(s, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char*)&on, sizeof on);
#else
        setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on);  // restart while old connections close
#endif
        if (r->ai_family == AF_INET6 && at.any()) setsockopt(s, IPPROTO_IPV6, IPV6_V6ONLY, (const char*)&off, sizeof off);
        if (bind(s, r->ai_addr, (socklen_t)r->ai_addrlen) == 0 && ::listen(s, 16) == 0 && setNonBlocking(s)) break;
        lastErr = lastError();
        closeSock(s);
        s = kBad;
        if (addrInUse(lastErr)) break;  // the other family would only hide it
    }
    freeaddrinfo(res);
    if (s == kBad) {
        err = addrInUse(lastErr) ? "port " + std::to_string(at.port) + " is in use (another publisher?)"
                                 : "cannot listen on " + at.text() + ": " + errText(lastErr);
        close();
        return false;
    }
    sockaddr_storage ss{};
    socklen_t len = sizeof ss;
    getsockname(s, (sockaddr*)&ss, &len);
    port_ = ss.ss_family == AF_INET6 ? ntohs(((sockaddr_in6*)&ss)->sin6_port) : ntohs(((sockaddr_in*)&ss)->sin_port);
    listen_ = I(s);
    accepted_ = 0;
    return true;
}

void StreamTcpServer::close() {
    std::lock_guard<std::mutex> lk(m_);
    for (auto& c : conns_) closeSock(c->sock);
    conns_.clear();
    if (listen_ != -1) closeSock(S(listen_));
    listen_ = -1;
    port_ = 0;
    if (wsa_) wsaDown();
    wsa_ = false;
}

void StreamTcpServer::enqueue(Conn& c, const std::shared_ptr<const std::vector<uint8_t>>& buf, uint32_t samples) {
    if (c.dead) return;
    // The limit applies to the messages that wait; the first message of an
    // empty queue always goes, however large.
    if (!c.queue.empty() && c.queued + buf->size() > queueLimit_) {
        ++c.droppedMessages;
        c.droppedSamples += samples;
        return;
    }
    c.queue.push_back({buf});
    c.queued += buf->size();
    ++c.messages;
}

void StreamTcpServer::broadcast(const uint8_t* msg, size_t n, uint32_t samples) {
    if (n == 0 || n > kStreamTcpMaxMessage) return;
    std::lock_guard<std::mutex> lk(m_);
    if (conns_.empty()) return;
    auto buf = std::make_shared<std::vector<uint8_t>>(4 + n);
    put32(buf->data(), (uint32_t)n);
    memcpy(buf->data() + 4, msg, n);
    for (auto& c : conns_) enqueue(*c, buf, samples);
    // Start sending now: the poll that follows may wait for other sockets.
    for (auto& c : conns_) sendTo(*c);
}

void StreamTcpServer::sendTo(Conn& c) {
    while (!c.dead && !c.queue.empty()) {
        const auto& b = *c.queue.front().buf;
        const size_t left = b.size() - c.off;
        const int chunk = (int)std::min<size_t>(left, 1 << 20);
        const auto r = send(c.sock, (const char*)b.data() + c.off, chunk, kSendFlags);
        if (r < 0) {
            if (!wouldBlock(lastError())) c.dead = true;
            return;
        }
        c.off += (size_t)r;
        if (c.off == b.size()) {
            c.queued -= b.size();
            c.queue.pop_front();
            c.off = 0;
        }
    }
}

void StreamTcpServer::acceptAll() {
    for (;;) {
        sockaddr_storage ss{};
        socklen_t len = sizeof ss;
        const sock_t s = accept(S(listen_), (sockaddr*)&ss, &len);
        if (s == kBad) return;
        ++accepted_;
        if ((int)conns_.size() >= kStreamTcpMaxClients || !setNonBlocking(s)) {
            closeSock(s);
            continue;
        }
        tuneStream(s);
        auto c = std::make_unique<Conn>();
        c->sock = s;
        c->peer = peerText((sockaddr*)&ss, len);
        c->since = clk::now();
        auto hello = std::make_shared<std::vector<uint8_t>>(kStreamTcpHelloBytes);
        packStreamHello(hello->data());
        c->queue.push_back({hello});
        c->queued = hello->size();
        if (greeting) {
            const std::vector<uint8_t> g = greeting();
            if (!g.empty() && g.size() <= kStreamTcpMaxMessage) {
                auto buf = std::make_shared<std::vector<uint8_t>>(4 + g.size());
                put32(buf->data(), (uint32_t)g.size());
                memcpy(buf->data() + 4, g.data(), g.size());
                c->queue.push_back({buf});
                c->queued += buf->size();
            }
        }
        sendTo(*c);
        conns_.push_back(std::move(c));
    }
}

void StreamTcpServer::poll(int timeoutMs) {
    if (listen_ == -1) return;
    std::vector<pollfd_t> fds;
    {
        std::lock_guard<std::mutex> lk(m_);
        fds.resize(1 + conns_.size());
        fds[0].fd = S(listen_);
        fds[0].events = POLLIN;
        for (size_t i = 0; i < conns_.size(); ++i) {
            fds[1 + i].fd = conns_[i]->sock;
            fds[1 + i].events = (short)(POLLIN | (conns_[i]->queue.empty() ? 0 : POLLOUT));
        }
    }
    const int n = pollSocks(fds.data(), fds.size(), std::max(timeoutMs, 0));
    std::lock_guard<std::mutex> lk(m_);
    if (n > 0) {
        // fds[1..] are the connections of the list as it was: poll() and
        // broadcast() run on one thread, so the list did not change.
        for (size_t i = 0; i + 1 < fds.size() && i < conns_.size(); ++i) {
            Conn& c = *conns_[i];
            const short re = fds[1 + i].revents;
            if (re & (POLLERR | POLLNVAL)) c.dead = true;
            if (!c.dead && (re & (POLLIN | POLLHUP))) {
                // A subscriber sends nothing; read it away to see a close.
                char junk[512];
                const auto r = recv(c.sock, junk, sizeof junk, 0);
                if (r == 0 || (r < 0 && !wouldBlock(lastError()))) c.dead = true;
            }
            if (!c.dead && (re & POLLOUT)) sendTo(c);
        }
        if (fds[0].revents & POLLIN) acceptAll();
    }
    conns_.erase(std::remove_if(conns_.begin(), conns_.end(),
                                [](const std::unique_ptr<Conn>& c) {
                                    if (c->dead) closeSock(c->sock);
                                    return c->dead;
                                }),
                 conns_.end());
}

void StreamTcpServer::flush(int timeoutMs) {
    const auto until = clk::now() + std::chrono::milliseconds(timeoutMs);
    for (;;) {
        bool pending = false;
        {
            std::lock_guard<std::mutex> lk(m_);
            for (auto& c : conns_) pending = pending || (!c->dead && !c->queue.empty());
        }
        const auto now = clk::now();
        if (!pending || now >= until) return;
        poll((int)std::max<int64_t>(1, std::chrono::duration_cast<std::chrono::milliseconds>(until - now).count()));
    }
}

std::vector<StreamTcpServer::Client> StreamTcpServer::clients() const {
    std::lock_guard<std::mutex> lk(m_);
    std::vector<Client> out;
    const auto now = clk::now();
    for (const auto& c : conns_) {
        if (c->dead) continue;
        Client k;
        k.peer = c->peer;
        k.queuedBytes = c->queued - c->off;
        k.messages = c->messages;
        k.droppedMessages = c->droppedMessages;
        k.droppedSamples = c->droppedSamples;
        k.seconds = std::chrono::duration<double>(now - c->since).count();
        out.push_back(k);
    }
    return out;
}

size_t StreamTcpServer::clientCount() const {
    std::lock_guard<std::mutex> lk(m_);
    return (size_t)std::count_if(conns_.begin(), conns_.end(), [](const std::unique_ptr<Conn>& c) { return !c->dead; });
}

int64_t StreamTcpServer::accepted() const {
    std::lock_guard<std::mutex> lk(m_);
    return accepted_;
}

// ---------------------------------------------------------------------------
// StreamTcpClient

StreamTcpClient::StreamTcpClient() = default;
StreamTcpClient::~StreamTcpClient() { close(); }

void StreamTcpClient::close() {
    if (sock_ != -1) closeSock(S(sock_));
    sock_ = -1;
    reader_.reset();
    if (wsa_) wsaDown();
    wsa_ = false;
}

bool StreamTcpClient::connect(const TcpEndpoint& to, int timeoutMs, std::string& err) {
    close();
    if (to.any()) {
        err = "no host to connect to";
        return false;
    }
    if (!wsaUp()) {
        err = "cannot start Winsock";
        return false;
    }
    wsa_ = true;
    addrinfo hints{};
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_flags = AI_NUMERICSERV;
    hints.ai_family = AF_UNSPEC;
    addrinfo* res = nullptr;
    const std::string portText = std::to_string(to.port);
    if (const int rc = getaddrinfo(to.host.c_str(), portText.c_str(), &hints, &res); rc != 0) {
        err = "cannot find " + to.host + ": " + gai_strerror(rc);
        close();
        return false;
    }
    const auto until = clk::now() + std::chrono::milliseconds(timeoutMs);
    std::string why = "no address";
    sock_t s = kBad;
    for (addrinfo* r = res; r && s == kBad; r = r->ai_next) {
        s = socket(r->ai_family, r->ai_socktype, r->ai_protocol);
        if (s == kBad || !setNonBlocking(s)) {
            why = errText(lastError());
            if (s != kBad) closeSock(s);
            s = kBad;
            continue;
        }
        tuneStream(s);
        if (::connect(s, r->ai_addr, (socklen_t)r->ai_addrlen) != 0) {
            const int e = lastError();
            if (!inProgress(e)) {
                why = errText(e);
                closeSock(s);
                s = kBad;
                continue;
            }
            pollfd_t p{};
            p.fd = s;
            p.events = POLLOUT;
            const auto left = std::chrono::duration_cast<std::chrono::milliseconds>(until - clk::now()).count();
            const int n = pollSocks(&p, 1, (int)std::max<int64_t>(left, 0));
            int soErr = 0;
            socklen_t len = sizeof soErr;
            if (n <= 0) {
                why = "no answer";
                closeSock(s);
                s = kBad;
                continue;
            }
            getsockopt(s, SOL_SOCKET, SO_ERROR, (char*)&soErr, &len);
            if (soErr != 0) {
                why = errText(soErr);
                closeSock(s);
                s = kBad;
            }
        }
    }
    freeaddrinfo(res);
    if (s == kBad) {
        err = "cannot connect to " + to.text() + ": " + why;
        close();
        return false;
    }
    sock_ = I(s);
    reader_.reset();
    return true;
}

int StreamTcpClient::receive(std::vector<uint8_t>& msg, int timeoutMs, std::string& why) {
    if (sock_ == -1) {
        why = "not connected";
        return -1;
    }
    const auto until = clk::now() + std::chrono::milliseconds(timeoutMs);
    rx_.resize(256 << 10);
    for (;;) {
        const int got = reader_.next(msg, why);
        if (got != 0) return got;
        const auto left = std::chrono::duration_cast<std::chrono::milliseconds>(until - clk::now()).count();
        pollfd_t p{};
        p.fd = S(sock_);
        p.events = POLLIN;
        const int n = pollSocks(&p, 1, (int)std::max<int64_t>(left, 0));
        if (n < 0 && !wouldBlock(lastError())) {
            why = errText(lastError());
            return -1;
        }
        if (n <= 0) {
            if (left <= 0) return 0;
            continue;
        }
        const auto r = recv(S(sock_), (char*)rx_.data(), (int)rx_.size(), 0);
        if (r == 0) {
            why = reader_.gotHello() ? "the publisher closed the connection"
                                     : "the connection closed before the wvt hello (not a wvt publisher?)";
            return -1;
        }
        if (r < 0) {
            if (wouldBlock(lastError())) continue;
            why = errText(lastError());
            return -1;
        }
        reader_.feed(rx_.data(), (size_t)r);
    }
}
