// net/stream_tcp.h with the Rust module (wvt_net::tcp). The sockets are Rust's: listen_ and
// sock_ hold its objects.
#include "net/stream_tcp.h"

#include "wvt_rust_net.h"

uint32_t streamTcpMaxSamples(SampleFormat f) {
    const int bytes = streamBytesPerSample(f);
    return bytes ? (uint32_t)(kStreamTcpMaxPayload / (size_t)bytes) : 0;
}

void packStreamHello(uint8_t* out) {
    const uint8_t hello[kStreamTcpHelloBytes] = {'W', 'V', 'T', 'S', kStreamTcpVersion, 0, 0, 0};
    memcpy(out, hello, sizeof hello);
}
bool checkStreamHello(const uint8_t* p, std::string& why) {
    return rust::call(rust::Op::NetCheckHello, (int*)nullptr, why, std::string((const char*)p, kStreamTcpHelloBytes));
}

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
    WvtBytes m;
    WvtBuf e;
    const int got = wvt_rust_tcp_frame(buf_.data(), buf_.size(), &at_, &hello_, &m, &e);
    if (got > 0) msg.assign(m.data, m.data + m.len);
    if (got < 0) why = rust::take(e);
    return got;
}
void StreamFrameReader::reset() {
    buf_.clear();
    at_ = 0;
    hello_ = false;
}

std::string TcpEndpoint::text() const {
    const std::string h = host.empty() ? "*" : host.find(':') != std::string::npos ? "[" + host + "]" : host;
    return h + ":" + std::to_string(port);
}
bool parseTcpEndpoint(const std::string& s, bool listen, TcpEndpoint& e, std::string& err) {
    e = TcpEndpoint{};
    return rust::call(rust::Op::NetTcpAddress, &e, err, s, listen);
}
bool checkBuiltinAddress(const std::string& s, std::string& why) {
    return rust::call(rust::Op::NetCheckBuiltinAddress, (int*)nullptr, why, s);
}
std::string defaultPublishAddress(const std::string& zmqAddress) {
    return rust::get<std::string>(rust::Op::NetPublishAddress, zmqAddress);
}

// ---------------------------------------------------------------------------
// The server. m_ guards listen_ against close(): clients() comes from any thread.

struct StreamTcpServer::Conn {};

StreamTcpServer::StreamTcpServer() = default;
StreamTcpServer::~StreamTcpServer() { close(); }

static void* server(intptr_t s) { return s == -1 ? nullptr : (void*)s; }

bool StreamTcpServer::listening() const { return listen_ != -1; }
int StreamTcpServer::port() const { return port_; }

bool StreamTcpServer::listen(const TcpEndpoint& at, std::string& err) {
    close();
    rust::init();
    WvtBuf e;
    void* s = wvt_rust_server_listen((const uint8_t*)at.host.data(), at.host.size(), (uint16_t)at.port, &e);
    if (!s) {
        err = rust::take(e);
        return false;
    }
    std::lock_guard<std::mutex> lk(m_);
    listen_ = (intptr_t)s;
    port_ = wvt_rust_server_port(s);
    accepted_ = 0;
    return true;
}
void StreamTcpServer::close() {
    std::lock_guard<std::mutex> lk(m_);
    if (void* s = server(listen_)) {
        accepted_ = wvt_rust_server_accepted(s);
        wvt_rust_server_close(s);
    }
    listen_ = -1;
    port_ = 0;
}
void StreamTcpServer::broadcast(const uint8_t* msg, size_t n, uint32_t samples) {
    if (void* s = server(listen_)) wvt_rust_server_broadcast(s, msg, n, samples, queueLimit_);
}

// The greeting of the server `context`.
static void greet(void* context, void* out) {
    const auto& greeting = ((const StreamTcpServer*)context)->greeting;
    if (!greeting) return;
    const std::vector<uint8_t> m = greeting();
    wvt_rust_greet(out, m.data(), m.size());
}
void StreamTcpServer::poll(int timeoutMs) {
    if (void* s = server(listen_)) wvt_rust_server_poll(s, timeoutMs, false, greet, this);
}
void StreamTcpServer::flush(int timeoutMs) {
    if (void* s = server(listen_)) wvt_rust_server_poll(s, timeoutMs, true, greet, this);
}

std::vector<StreamTcpServer::Client> StreamTcpServer::clients() const {
    std::lock_guard<std::mutex> lk(m_);
    std::vector<Client> out;
    if (void* s = server(listen_)) wire::Dec(rust::take(wvt_rust_server_clients(s))).all(out);
    return out;
}
size_t StreamTcpServer::clientCount() const {
    std::lock_guard<std::mutex> lk(m_);
    void* s = server(listen_);
    return s ? wvt_rust_server_count(s) : 0;
}
int64_t StreamTcpServer::accepted() const {
    std::lock_guard<std::mutex> lk(m_);
    void* s = server(listen_);
    return s ? wvt_rust_server_accepted(s) : accepted_;
}

// ---------------------------------------------------------------------------
// The client.

StreamTcpClient::StreamTcpClient() = default;
StreamTcpClient::~StreamTcpClient() { close(); }

void StreamTcpClient::close() {
    if (sock_ != -1) wvt_rust_client_close((void*)sock_);
    sock_ = -1;
    wsa_ = false;
}
bool StreamTcpClient::connect(const TcpEndpoint& to, int timeoutMs, std::string& err) {
    close();
    rust::init();
    WvtBuf e;
    void* c = wvt_rust_client_connect((const uint8_t*)to.host.data(), to.host.size(), (uint16_t)to.port, timeoutMs, &e);
    if (!c) {
        err = rust::take(e);
        return false;
    }
    sock_ = (intptr_t)c;
    return true;
}
int StreamTcpClient::receive(std::vector<uint8_t>& msg, int timeoutMs, std::string& why) {
    if (sock_ == -1) {
        why = "not connected";
        return -1;
    }
    WvtBytes m;
    WvtBuf e;
    const int got = wvt_rust_client_receive((void*)sock_, timeoutMs, &m, &e);
    if (got > 0) msg.assign(m.data, m.data + m.len);
    if (got < 0) why = rust::take(e);
    return got;
}
