#pragma once
// The Rust network modules as C++ sees them (rust/crates/wvt-ffi/src/net_abi.rs and
// net_wire.rs): what runs for each message has its own functions, the rest goes through
// rust::call with the structs of src/net as messages.
#include "net/stream_tcp.h"
#include "net/zmq_format.h"
#include "net/zmq_wire.h"
#include "wvt_rust.h"

extern "C" {
struct WvtStreamHeader {
    int32_t kind, fmt;
    uint32_t flags, streamId, count;
    uint64_t index;
    double fc, rate, gain;
    uint64_t timeNs;
};
struct WvtStreamMessage {
    WvtStreamHeader h;
    const uint8_t* samples;
    size_t sampleBytes;
    bool converted, hasIndex, hasSeq;
    uint64_t seq;
    WvtBuf info;
};
struct WvtBytes {
    const uint8_t* data;
    size_t len;
};

bool wvt_rust_wire_parse(const uint8_t* p, size_t n, WvtStreamMessage* out, WvtBuf* why);
void wvt_rust_wire_pack(const WvtStreamHeader* h, uint8_t* out);
int32_t wvt_rust_wire_sample_bytes(int32_t fmt);
int32_t wvt_rust_tracker_next(const WvtStreamHeader* h, bool* started, uint32_t* id, uint64_t* expected, uint64_t* lost);
int32_t wvt_rust_counter_next(uint64_t seq, uint64_t mask, bool* started, uint64_t* expected, uint64_t* lost);

void* wvt_rust_format_open(const uint8_t* p, size_t n);
void wvt_rust_format_close(void* f);
bool wvt_rust_format_decode(void* f, const uint8_t* p, size_t n, WvtStreamMessage* out, WvtBuf* why);
bool wvt_rust_format_encode(void* f, const WvtStreamHeader* h, uint64_t seq, int32_t native, const uint8_t* samples,
                            size_t n, WvtBytes* out, WvtBuf* why);

int32_t wvt_rust_tcp_frame(const uint8_t* p, size_t n, size_t* at, bool* hello, WvtBytes* out, WvtBuf* why);
void* wvt_rust_server_listen(const uint8_t* host, size_t n, uint16_t port, WvtBuf* why);
void wvt_rust_server_close(void* s);
int32_t wvt_rust_server_port(const void* s);
void wvt_rust_server_broadcast(const void* s, const uint8_t* p, size_t n, uint32_t samples, size_t limit);
void wvt_rust_greet(void* out, const uint8_t* p, size_t n);
void wvt_rust_server_poll(const void* s, int32_t timeoutMs, bool flush, void (*greeting)(void*, void*), void* context);
WvtBuf wvt_rust_server_clients(const void* s);
size_t wvt_rust_server_count(const void* s);
int64_t wvt_rust_server_accepted(const void* s);
void* wvt_rust_client_connect(const uint8_t* host, size_t n, uint16_t port, int32_t timeoutMs, WvtBuf* why);
void wvt_rust_client_close(void* c);
int32_t wvt_rust_client_receive(void* c, int32_t timeoutMs, WvtBytes* out, WvtBuf* why);
}

namespace wire {
template <class A>
void fields(A& a, StreamInfo& i) { a.all(i.driver, i.description); }
template <class A>
void fields(A& a, StreamAddress& s) { a.all(s.iface, s.ip, s.port, s.multicast); }
template <class A>
void fields(A& a, StreamIface& i) { a.all(i.name, i.ip, i.up, i.running, i.loopback, i.pointToPoint); }
template <class A>
void fields(A& a, TcpEndpoint& e) { a.all(e.host, e.port); }
template <class A>
void fields(A& a, StreamTcpServer::Client& c) {
    a.all(c.peer, c.queuedBytes, c.messages, c.droppedMessages, c.droppedSamples, c.seconds);
}
template <class A>
void fields(A& a, FormatField& f) { a.all(f.set, f.type, f.bigEndian, f.offset, f.scale); }
template <class A>
void fields(A& a, FormatMatch& m) { a.all(m.name, m.offset, m.bytes); }
template <class A>
void fields(A& a, ProtoField& f) { a.all(f.set, f.type, f.path, f.name, f.scale, f.packed); }
template <class A>
void fields(A& a, ProtoMatch& m) { a.all(m.name, m.kind, m.type, m.path, m.raw, m.text); }
template <class A>
void fields(A& a, ProtoLayout& p) {
    a.all(p.schemaFile, p.schemaMessage, p.matches, p.fc, p.rate, p.gain, p.timeNs, p.index, p.seq, p.samples, p.i, p.q);
}
template <class A>
void fields(A& a, StreamFormat& f) {
    a.all(f.id, f.name, f.description, f.path, f.builtin, f.encoding, f.socket, f.tcp, f.bind, f.address, f.topic, f.group,
          f.frame, f.maxBytes, f.headerBytes, f.matches, f.fc, f.rate, f.gain, f.timeNs, f.index, f.seq, f.count, f.sampleFmt,
          f.bigEndian, f.swapIQ, f.fixedRate, f.fixedFc, f.fixedGain, f.proto);
}
template <class A>
void fields(A& a, StreamFormatEntry& e) { a.all(e.format, e.error, e.warnings); }
}  // namespace wire

namespace rust {
inline WvtStreamHeader header(const StreamHeader& h) {
    return {(int32_t)h.kind, (int32_t)h.fmt, h.flags, h.streamId, h.count, h.index, h.fc, h.rate, h.gain, h.timeNs};
}
// `r` as the message `m`. Its samples stay where they are.
void message(const WvtStreamMessage& r, StreamMessage& m);
}  // namespace rust
