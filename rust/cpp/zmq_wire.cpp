// net/zmq_wire.h with the Rust module (wvt_net::wire).
#include "net/zmq_wire.h"

#include "wvt_rust_net.h"

namespace rust {
void message(const WvtStreamMessage& r, StreamMessage& m) {
    m = StreamMessage{};
    m.h = {(StreamKind)r.h.kind, (SampleFormat)r.h.fmt, (uint8_t)r.h.flags, r.h.streamId, r.h.count, r.h.index,
           r.h.fc, r.h.rate, r.h.gain, r.h.timeNs};
    m.samples = r.sampleBytes ? r.samples : nullptr;
    m.sampleBytes = r.sampleBytes;
    if (r.info.data) wire::Dec(take(r.info)).all(m.info);
}
}  // namespace rust

int streamBytesPerSample(SampleFormat f) { return wvt_rust_wire_sample_bytes((int32_t)f); }

uint32_t streamMaxSamples(SampleFormat f) {
    const int bytes = streamBytesPerSample(f);
    return bytes ? (uint32_t)(kStreamMaxPayload / (size_t)bytes) : 0;
}

void packStreamHeader(const StreamHeader& h, uint8_t* out) {
    const WvtStreamHeader r = rust::header(h);
    wvt_rust_wire_pack(&r, out);
}

std::vector<uint8_t> packStreamInfo(const StreamHeader& h, const StreamInfo& info) {
    const auto b = rust::get<std::string>(rust::Op::NetPackInfo, info, h.fmt, h.flags, h.streamId, h.index, h.timeNs, h.fc,
                                          h.rate, h.gain);
    return {b.begin(), b.end()};
}

bool parseStreamMessage(const uint8_t* p, size_t n, StreamMessage& m, std::string& why) {
    WvtStreamMessage r;
    WvtBuf e;
    if (!wvt_rust_wire_parse(p, n, &r, &e)) {
        m = StreamMessage{};
        why = rust::take(e);
        return false;
    }
    rust::message(r, m);
    return true;
}

std::string StreamAddress::text() const { return (iface.empty() ? "" : iface + ";") + ip + ":" + std::to_string(port); }
std::string StreamAddress::endpoint() const { return "udp://" + text(); }
bool parseStreamAddress(const std::string& s, StreamAddress& a, std::string& err) {
    a = StreamAddress{};
    return rust::call(rust::Op::NetUdpAddress, &a, err, s);
}

std::string pickStreamAddress(const std::vector<StreamIface>& ifaces) {
    return rust::get<std::string>(rust::Op::NetPickAddress, ifaces);
}
std::vector<StreamIface> streamInterfaces() { return rust::get<std::vector<StreamIface>>(rust::Op::NetInterfaces); }
std::string defaultStreamAddress() { return rust::get<std::string>(rust::Op::NetDefaultAddress); }

StreamTracker::Result StreamTracker::next(const StreamHeader& h) {
    const WvtStreamHeader r = rust::header(h);
    Result out;
    out.event = (Event)wvt_rust_tracker_next(&r, &started_, &id_, &expected_, &out.lost);
    return out;
}
