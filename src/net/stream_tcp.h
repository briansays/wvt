#pragma once
// The TCP transport of the wvt network stream (issue #157), without libzmq.
// The publisher listens; any number of subscribers connect, from this
// computer or another network.
//
// On a connection the server first sends an 8-byte hello:
//
//   0  char[4]  magic "WVTS"
//   4  u8       transport version (1)
//   5  u8[3]    reserved: 0 when sent, ignored when read
//
// then frames: a u32 length (little-endian), then one message of the wire
// format (net/zmq_wire.h: the 64-byte header, then samples or info). A
// subscriber gets the info message first, then data from the newest sample.
// The stream goes one way: the server reads and discards what a client
// sends, only to see when the client goes away.
//
// Each client has its own queue with a byte limit. A client that does not
// keep up loses whole messages (the sample index shows the gap); it never
// slows the publisher or the other clients.
#include <cstddef>
#include <cstdint>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

#include "net/zmq_wire.h"

constexpr size_t kStreamTcpMaxPayload = 256 << 10;  // samples of one data message on TCP
constexpr size_t kStreamTcpMaxMessage = kStreamHeaderBytes + kStreamTcpMaxPayload;
constexpr size_t kStreamTcpHelloBytes = 8;
constexpr uint8_t kStreamTcpVersion = 1;
constexpr size_t kStreamTcpQueueBytes = 64 << 20;  // the default queue limit of each client
constexpr int kStreamTcpMaxClients = 32;

// The most samples of format `f` in one data message on TCP.
uint32_t streamTcpMaxSamples(SampleFormat f);

void packStreamHello(uint8_t* out);  // out[0..kStreamTcpHelloBytes)
bool checkStreamHello(const uint8_t* p, std::string& why);

// Splits the received bytes of a connection into messages: the hello, then
// frames. A frame of 0 bytes or above kStreamTcpMaxMessage is an error: the
// connection is not a wvt stream, or it is broken.
class StreamFrameReader {
public:
    void feed(const uint8_t* p, size_t n);
    // 1: `msg` has the next message; 0: more bytes are needed; -1: bad input (`why`).
    int next(std::vector<uint8_t>& msg, std::string& why);
    void reset();
    size_t buffered() const { return buf_.size() - at_; }
    bool gotHello() const { return hello_; }

private:
    std::vector<uint8_t> buf_;
    size_t at_ = 0;
    bool hello_ = false;
};

// A TCP address: "HOST[:PORT]" or "[IPv6][:PORT]". To listen, the host may
// be "*" or empty (every interface): "*:5600", ":5600". Port 0 (listen
// only) picks a free port.
struct TcpEndpoint {
    std::string host;  // a name, IPv4 or IPv6 (without brackets); empty = any (listen)
    int port = kStreamDefaultPort;
    bool any() const { return host.empty(); }
    std::string text() const;  // "host:port", "[v6]:port", "*:port"
};
bool parseTcpEndpoint(const std::string& s, bool listen, TcpEndpoint& e, std::string& err);

// zmq.address, the address of the built-in format: the publisher's
// "host[:port]" (TCP), or "udp://a.b.c.d[:port]" / "[iface;]group[:port]"
// (UDP). False (why set) when it is neither.
bool checkBuiltinAddress(const std::string& s, std::string& why);
// Where the publisher of the built-in format listens by default, from
// zmq.address: "*:PORT" with its port (5600 when empty); a UDP address as it is.
std::string defaultPublishAddress(const std::string& zmqAddress);

// The server side. One thread drives it: listen, then broadcast() and
// poll() in turns; clients() may be called from any thread.
class StreamTcpServer {
public:
    struct Client {
        std::string peer;  // "a.b.c.d:port"
        size_t queuedBytes = 0;
        int64_t messages = 0;         // messages sent (queued in full)
        int64_t droppedMessages = 0;  // messages it lost: its queue was full
        int64_t droppedSamples = 0;
        double seconds = 0;  // connected for
    };

    StreamTcpServer();
    ~StreamTcpServer();
    StreamTcpServer(const StreamTcpServer&) = delete;
    StreamTcpServer& operator=(const StreamTcpServer&) = delete;

    bool listen(const TcpEndpoint& at, std::string& err);
    void close();
    bool listening() const;
    int port() const;  // the port it listens on (port 0 picks one)

    // The first message of each new client, after the hello: the info
    // message. Called on the thread that calls poll().
    std::function<std::vector<uint8_t>()> greeting;
    void setQueueLimit(size_t bytes) { queueLimit_ = bytes; }

    // Queues one message for each client. `samples`: the samples in it, for
    // the count of a client that drops it.
    void broadcast(const uint8_t* msg, size_t n, uint32_t samples = 0);
    void broadcast(const std::vector<uint8_t>& msg, uint32_t samples = 0) { broadcast(msg.data(), msg.size(), samples); }
    // Accepts new clients, sends, and notices closed ones; waits at most
    // `timeoutMs` for the sockets.
    void poll(int timeoutMs);
    // Sends the queues until they are empty or `timeoutMs` passed (at stop).
    void flush(int timeoutMs);

    std::vector<Client> clients() const;
    size_t clientCount() const;
    int64_t accepted() const;  // connections since listen()

private:
    struct Conn;
    void acceptAll();
    void sendTo(Conn& c);
    void enqueue(Conn& c, const std::shared_ptr<const std::vector<uint8_t>>& buf, uint32_t samples);

    intptr_t listen_ = -1;
    int port_ = 0;
    size_t queueLimit_ = kStreamTcpQueueBytes;
    int64_t accepted_ = 0;
    bool wsa_ = false;
    mutable std::mutex m_;  // guards conns_ (the list and the counters)
    std::vector<std::unique_ptr<Conn>> conns_;
};

// The subscriber side.
class StreamTcpClient {
public:
    StreamTcpClient();
    ~StreamTcpClient();
    StreamTcpClient(const StreamTcpClient&) = delete;
    StreamTcpClient& operator=(const StreamTcpClient&) = delete;

    bool connect(const TcpEndpoint& to, int timeoutMs, std::string& err);
    // 1: `msg` has the next message; 0: none in `timeoutMs`; -1: the server
    // closed the connection or it failed (`why`).
    int receive(std::vector<uint8_t>& msg, int timeoutMs, std::string& why);
    void close();
    bool connected() const { return sock_ != -1; }

private:
    intptr_t sock_ = -1;
    bool wsa_ = false;
    StreamFrameReader reader_;
    std::vector<uint8_t> rx_;
};
