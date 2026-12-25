// A simulated USRP behind the calls of UHD's C API that wvt uses, so the backend can be built
// and tested without the library or a device. It receives in real time a tone at 100.2 MHz (it
// moves with the tuning, and its level follows the gain) and noise, and it keeps what the
// transmitter sends for uhd_sim_tx_state().
// Environment, for tests:
//   WVT_UHD_SIM=NAME        the device: B205mini (default), X310 (two channels, on the
//                           network), or "none"
//   WVT_UHD_SIM_FAIL=NAME   the function uhd_NAME fails
//   WVT_UHD_SIM_OFF=TX      the transmitter tunes 100 Hz too high ("once": only the next time)
//   WVT_UHD_SIM_OVERRUN=N   the receiver loses 5000 samples after each N packets
//   WVT_UHD_SIM_UNDERRUN=N  the transmitter reports an underflow after each N packets
//   WVT_UHD_SIM_UNPLUG=S    the streams stop S seconds after they start
//   WVT_UHD_SIM_LOG=FILE    adds a line for each call that changes the device
#include <uhd.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <complex>
#include <cstddef>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "sim_env.h"
#include "uhd_sim.h"

// What crates/wvt-live/src/uhd/api.rs says about the header.
static_assert(sizeof(uhd_error) == 4 && UHD_ERROR_NONE == 0);
static_assert(sizeof(uhd_tune_request_policy_t) == 4 && UHD_TUNE_REQUEST_POLICY_AUTO == 65);
static_assert(sizeof(uhd_stream_mode_t) == 4 && UHD_STREAM_MODE_START_CONTINUOUS == 97 && UHD_STREAM_MODE_STOP_CONTINUOUS == 111);
static_assert(sizeof(uhd_rx_metadata_error_code_t) == 4 && UHD_RX_METADATA_ERROR_CODE_NONE == 0 &&
              UHD_RX_METADATA_ERROR_CODE_TIMEOUT == 1 && UHD_RX_METADATA_ERROR_CODE_OVERFLOW == 8);
static_assert(sizeof(uhd_async_metadata_event_code_t) == 4 && UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW == 2 &&
              UHD_ASYNC_METADATA_EVENT_CODE_SEQ_ERROR == 4 && UHD_ASYNC_METADATA_EVENT_CODE_TIME_ERROR == 8 &&
              UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW_IN_PACKET == 0x10 && UHD_ASYNC_METADATA_EVENT_CODE_SEQ_ERROR_IN_BURST == 0x20);
static_assert(sizeof(uhd_tune_request_t) == 48 && offsetof(uhd_tune_request_t, target_freq) == 0 &&
              offsetof(uhd_tune_request_t, rf_freq_policy) == 8 && offsetof(uhd_tune_request_t, rf_freq) == 16 &&
              offsetof(uhd_tune_request_t, dsp_freq_policy) == 24 && offsetof(uhd_tune_request_t, dsp_freq) == 32 &&
              offsetof(uhd_tune_request_t, args) == 40);
static_assert(sizeof(uhd_tune_result_t) == 40 && offsetof(uhd_tune_result_t, actual_rf_freq) == 16 &&
              offsetof(uhd_tune_result_t, actual_dsp_freq) == 32);
static_assert(sizeof(uhd_usrp_rx_info_t) == 64 && offsetof(uhd_usrp_rx_info_t, mboard_serial) == 16);
static_assert(sizeof(uhd_stream_args_t) == 40 && offsetof(uhd_stream_args_t, cpu_format) == 0 &&
              offsetof(uhd_stream_args_t, otw_format) == 8 && offsetof(uhd_stream_args_t, args) == 16 &&
              offsetof(uhd_stream_args_t, channel_list) == 24 && offsetof(uhd_stream_args_t, n_channels) == 32);
static_assert(sizeof(uhd_stream_cmd_t) == 40 && offsetof(uhd_stream_cmd_t, stream_mode) == 0 &&
              offsetof(uhd_stream_cmd_t, num_samps) == 8 && offsetof(uhd_stream_cmd_t, stream_now) == 16 &&
              offsetof(uhd_stream_cmd_t, time_spec_full_secs) == 24 && offsetof(uhd_stream_cmd_t, time_spec_frac_secs) == 32);

namespace {
using Clock = std::chrono::steady_clock;
constexpr double kToneHz = 100.2e6, kPi = 3.14159265358979323846;
constexpr size_t kPacket = 2040;
const std::string kSim = "WVT_UHD_SIM";

struct Span {
    double min, max, step;
};
struct Model {
    std::string found, name, serial;
    size_t channels;
    std::vector<std::string> rxAntennas, txAntennas, refs;
    Span freq, rxGain, txGain, rates, bandwidth;
    bool agc, usb;
};
Model model(bool x310) {
    if (x310)
        return {"type=x300,addr=192.168.40.2,fpga=HG,name=,serial=3150ABC,product=X310", "X310", "3150ABC", 2,
                {"TX/RX", "RX2"}, {"TX/RX"}, {"internal", "external", "gpsdo"}, {10e6, 6e9, 0}, {0, 31.5, 0.5}, {0, 31.5, 0.5},
                {195312.5, 200e6, 0}, {160e6, 160e6, 0}, false, false};
    return {"type=b200,name=MyB205,serial=31A2B3C,product=B205mini", "B205mini", "31A2B3C", 1,
            {"TX/RX", "RX2"}, {"TX/RX"}, {"internal", "external"}, {50e6, 6e9, 0}, {0, 76, 1}, {0, 89.75, 0.25},
            {200e3, 61.44e6, 0}, {200e3, 56e6, 0}, true, true};
}

std::mutex lastM;
std::string last;
// The result of a call. An error has a text on two lines, as those of UHD.
uhd_error result(const char* name, bool ok) {
    if (ok && !simFails(kSim, name)) return UHD_ERROR_NONE;
    std::lock_guard<std::mutex> lk(lastM);
    last = std::string("RuntimeError: simulated failure\n    in ") + name + "\n";
    return UHD_ERROR_RUNTIME;
}
uhd_error call(const char* name, const std::string& args, bool ok = true) {
    const uhd_error e = result(name, ok);
    simLog(kSim, name, args, (int)e);
    return e;
}
std::string at(double v, size_t chan) { return simNumber(v) + ", " + std::to_string(chan); }
void copyText(const std::string& s, char* to, size_t size) {
    if (size == 0) return;
    memset(to, 0, size);
    memcpy(to, s.data(), std::min(s.size(), size - 1));
}
int openDevices = 0;
std::mutex stateM;
uhd_sim_tx_state_t txState;
}  // namespace

struct uhd_usrp {
    Model m;
    struct Way {
        std::atomic<double> rate{0}, freq{0}, gain{0};
    } rx, tx;
    std::atomic<bool> agc{false};
};
struct uhd_rx_streamer {
    uhd_usrp* usrp = nullptr;
    std::atomic<bool> running{false};
    Clock::time_point start;
    int64_t sent = 0, lost = 0, packets = 0;
    bool reported = false;
    double phase = 0;
    uint32_t noise = 0x12345678;
};
struct uhd_tx_streamer {
    uhd_usrp* usrp = nullptr;
    Clock::time_point start;
    int64_t sent = 0, packets = 0, underruns = 0;
};
namespace {
struct SimRxMetadata {
    uhd_rx_metadata_error_code_t error = UHD_RX_METADATA_ERROR_CODE_NONE;
    bool timed = false;
    int64_t whole = 0;
    double part = 0;
};
struct SimTxMetadata {
    bool first, last;
};
struct SimAsync {
    uhd_async_metadata_event_code_t code = UHD_ASYNC_METADATA_EVENT_CODE_BURST_ACK;
};
// The handles of the small objects point to the simulator's own types.
template <class T, class H>
T& own(H h) { return *reinterpret_cast<T*>(h); }
template <class T, class H>
void release(H* h) {
    delete reinterpret_cast<T*>(*h);
    *h = nullptr;
}
uhd_error span(const char* name, uhd_meta_range_handle h, const Span& s) {
    const uhd_error e = result(name, true);
    if (e == UHD_ERROR_NONE) own<Span>(h) = s;
    return e;
}
uhd_error strings(const char* name, uhd_string_vector_handle* h, const std::vector<std::string>& v) {
    const uhd_error e = result(name, true);
    if (e == UHD_ERROR_NONE) own<std::vector<std::string>>(*h) = v;
    return e;
}
bool among(const std::vector<std::string>& v, const char* s) { return std::find(v.begin(), v.end(), s) != v.end(); }
bool unplugged(Clock::time_point start) {
    const std::string s = simEnv(kSim + "_UNPLUG");
    return !s.empty() && std::chrono::duration<double>(Clock::now() - start).count() > atof(s.c_str());
}
int64_t every(const char* name) { return atoll(simEnv(kSim + name).c_str()); }
void waitFor(Clock::time_point start, double seconds) {
    std::this_thread::sleep_until(start + std::chrono::duration_cast<Clock::duration>(std::chrono::duration<double>(seconds)));
}
// The master clock: the B2xx makes any rate, the X310 divides 200 MHz by a whole number.
double coerced(const Model& m, double rate) {
    rate = std::clamp(rate, m.rates.min, m.rates.max);
    return m.usb ? rate : 200e6 / std::round(200e6 / rate);
}
}  // namespace

extern "C" {
void uhd_sim_tx_state(uhd_sim_tx_state_t* s) {
    std::lock_guard<std::mutex> lk(stateM);
    *s = txState;
}

uhd_error uhd_get_last_error(char* out, size_t size) {
    std::lock_guard<std::mutex> lk(lastM);
    copyText(last, out, size);
    return UHD_ERROR_NONE;
}

uhd_error uhd_string_vector_make(uhd_string_vector_handle* h) {
    *h = reinterpret_cast<uhd_string_vector_handle>(new std::vector<std::string>);
    return UHD_ERROR_NONE;
}
uhd_error uhd_string_vector_free(uhd_string_vector_handle* h) { return release<std::vector<std::string>>(h), UHD_ERROR_NONE; }
uhd_error uhd_string_vector_size(uhd_string_vector_handle h, size_t* n) {
    *n = own<std::vector<std::string>>(h).size();
    return UHD_ERROR_NONE;
}
uhd_error uhd_string_vector_at(uhd_string_vector_handle h, size_t i, char* out, size_t size) {
    copyText(own<std::vector<std::string>>(h).at(i), out, size);
    return UHD_ERROR_NONE;
}
uhd_error uhd_meta_range_make(uhd_meta_range_handle* h) {
    *h = reinterpret_cast<uhd_meta_range_handle>(new Span{});
    return UHD_ERROR_NONE;
}
uhd_error uhd_meta_range_free(uhd_meta_range_handle* h) { return release<Span>(h), UHD_ERROR_NONE; }
uhd_error uhd_meta_range_start(uhd_meta_range_handle h, double* v) { return *v = own<Span>(h).min, UHD_ERROR_NONE; }
uhd_error uhd_meta_range_stop(uhd_meta_range_handle h, double* v) { return *v = own<Span>(h).max, UHD_ERROR_NONE; }
uhd_error uhd_meta_range_step(uhd_meta_range_handle h, double* v) { return *v = own<Span>(h).step, UHD_ERROR_NONE; }

uhd_error uhd_usrp_find(const char*, uhd_string_vector_handle* out) {
    const std::string name = simEnv(kSim);
    std::vector<std::string> v;
    if (name != "none") v.push_back(model(name == "X310").found);
    return strings("usrp_find", out, v);
}
uhd_error uhd_usrp_make(uhd_usrp_handle* h, const char* args) {
    const std::string name = simEnv(kSim), a = args;
    const Model m = model(name == "X310");
    // As UHD: each argument that the device knows must agree.
    bool ok = name != "none";
    for (const std::string key : {"serial=", "addr=", "type="}) {
        const size_t from = a.find(key);
        if (from == std::string::npos) continue;
        const std::string want = a.substr(from, a.find(',', from) - from);
        ok = ok && ("," + m.found + ",").find("," + want + ",") != std::string::npos;
    }
    std::lock_guard<std::mutex> lk(stateM);
    if (openDevices > 0) ok = false;
    const uhd_error e = call("usrp_make", a, ok);
    if (e != UHD_ERROR_NONE) return e;
    ++openDevices;
    *h = new uhd_usrp;
    (*h)->m = m;
    txState = {};
    return e;
}
uhd_error uhd_usrp_free(uhd_usrp_handle* h) {
    delete *h;
    *h = nullptr;
    std::lock_guard<std::mutex> lk(stateM);
    --openDevices;
    return call("usrp_free", "");
}
uhd_error uhd_usrp_get_rx_info(uhd_usrp_handle h, size_t, uhd_usrp_rx_info_t* info) {
    const uhd_error e = result("usrp_get_rx_info", true);
    if (e != UHD_ERROR_NONE) return e;
    memset(info, 0, sizeof *info);
    info->mboard_serial = new char[32];
    copyText(h->m.serial, info->mboard_serial, 32);
    return e;
}
uhd_error uhd_usrp_rx_info_free(uhd_usrp_rx_info_t* info) {
    delete[] info->mboard_serial;
    info->mboard_serial = nullptr;
    return UHD_ERROR_NONE;
}
uhd_error uhd_usrp_get_mboard_name(uhd_usrp_handle h, size_t, char* out, size_t size) {
    const uhd_error e = result("usrp_get_mboard_name", true);
    if (e == UHD_ERROR_NONE) copyText(h->m.name, out, size);
    return e;
}
uhd_error uhd_usrp_set_clock_source(uhd_usrp_handle h, const char* s, size_t) {
    return call("usrp_set_clock_source", s, among(h->m.refs, s));
}
uhd_error uhd_usrp_get_clock_sources(uhd_usrp_handle h, size_t, uhd_string_vector_handle* out) {
    return strings("usrp_get_clock_sources", out, h->m.refs);
}
uhd_error uhd_usrp_set_time_source(uhd_usrp_handle h, const char* s, size_t) {
    return call("usrp_set_time_source", s, among(h->m.refs, s));
}
uhd_error uhd_usrp_get_rx_num_channels(uhd_usrp_handle h, size_t* n) { return *n = h->m.channels, UHD_ERROR_NONE; }
uhd_error uhd_usrp_get_tx_num_channels(uhd_usrp_handle h, size_t* n) { return *n = h->m.channels, UHD_ERROR_NONE; }

uhd_error uhd_usrp_set_rx_rate(uhd_usrp_handle h, double rate, size_t chan) {
    const uhd_error e = call("usrp_set_rx_rate", at(rate, chan));
    if (e == UHD_ERROR_NONE) h->rx.rate = coerced(h->m, rate);
    return e;
}
uhd_error uhd_usrp_set_tx_rate(uhd_usrp_handle h, double rate, size_t chan) {
    const uhd_error e = call("usrp_set_tx_rate", at(rate, chan));
    if (e == UHD_ERROR_NONE) h->tx.rate = coerced(h->m, rate);
    return e;
}
uhd_error uhd_usrp_get_rx_rate(uhd_usrp_handle h, size_t, double* out) { return *out = h->rx.rate, UHD_ERROR_NONE; }
uhd_error uhd_usrp_get_tx_rate(uhd_usrp_handle h, size_t, double* out) { return *out = h->tx.rate, UHD_ERROR_NONE; }
uhd_error uhd_usrp_get_rx_rates(uhd_usrp_handle h, size_t, uhd_meta_range_handle out) {
    return span("usrp_get_rx_rates", out, h->m.rates);
}
uhd_error uhd_usrp_get_rx_antennas(uhd_usrp_handle h, size_t, uhd_string_vector_handle* out) {
    return strings("usrp_get_rx_antennas", out, h->m.rxAntennas);
}
uhd_error uhd_usrp_get_tx_antennas(uhd_usrp_handle h, size_t, uhd_string_vector_handle* out) {
    return strings("usrp_get_tx_antennas", out, h->m.txAntennas);
}
uhd_error uhd_usrp_set_rx_antenna(uhd_usrp_handle h, const char* a, size_t chan) {
    return call("usrp_set_rx_antenna", std::string(a) + ", " + std::to_string(chan), among(h->m.rxAntennas, a));
}
uhd_error uhd_usrp_set_tx_antenna(uhd_usrp_handle h, const char* a, size_t chan) {
    return call("usrp_set_tx_antenna", std::string(a) + ", " + std::to_string(chan), among(h->m.txAntennas, a));
}
uhd_error uhd_usrp_get_rx_freq_range(uhd_usrp_handle h, size_t, uhd_meta_range_handle out) {
    return span("usrp_get_rx_freq_range", out, h->m.freq);
}
uhd_error uhd_usrp_get_tx_freq_range(uhd_usrp_handle h, size_t, uhd_meta_range_handle out) {
    return span("usrp_get_tx_freq_range", out, h->m.freq);
}
// UHD takes a frequency out of range and tunes to the nearest one.
uhd_error uhd_usrp_set_rx_freq(uhd_usrp_handle h, uhd_tune_request_t* q, size_t chan, uhd_tune_result_t* r) {
    const uhd_error e = call("usrp_set_rx_freq", at(q->target_freq, chan) + ", " + (char)q->rf_freq_policy + (char)q->dsp_freq_policy);
    if (e != UHD_ERROR_NONE) return e;
    const double f = std::clamp(q->target_freq, h->m.freq.min, h->m.freq.max);
    *r = {f, f, f, 0, 0};
    h->rx.freq = f;
    return e;
}
uhd_error uhd_usrp_set_tx_freq(uhd_usrp_handle h, uhd_tune_request_t* q, size_t chan, uhd_tune_result_t* r) {
    const uhd_error e = call("usrp_set_tx_freq", at(q->target_freq, chan) + ", " + (char)q->rf_freq_policy + (char)q->dsp_freq_policy);
    if (e != UHD_ERROR_NONE) return e;
    static std::string before;
    const std::string off = simEnv(kSim + "_OFF");
    const bool wrong = off == "TX" || (off == "once" && before != "once");
    before = off;
    const double f = std::clamp(q->target_freq, h->m.freq.min, h->m.freq.max) + (wrong ? 100 : 0);
    *r = {f, f, f, 0, 0};
    h->tx.freq = f;
    std::lock_guard<std::mutex> lk(stateM);
    txState.freq = f;
    return e;
}
uhd_error uhd_usrp_get_rx_freq(uhd_usrp_handle h, size_t, double* out) { return *out = h->rx.freq, UHD_ERROR_NONE; }
uhd_error uhd_usrp_get_tx_freq(uhd_usrp_handle h, size_t, double* out) { return *out = h->tx.freq, UHD_ERROR_NONE; }
uhd_error uhd_usrp_set_rx_gain(uhd_usrp_handle h, double gain, size_t chan, const char* name) {
    const uhd_error e = call("usrp_set_rx_gain", at(gain, chan) + ", '" + name + "'");
    if (e == UHD_ERROR_NONE) h->rx.gain = std::round(gain / h->m.rxGain.step) * h->m.rxGain.step;
    return e;
}
uhd_error uhd_usrp_set_tx_gain(uhd_usrp_handle h, double gain, size_t chan, const char* name) {
    const uhd_error e = call("usrp_set_tx_gain", at(gain, chan) + ", '" + name + "'");
    if (e == UHD_ERROR_NONE) h->tx.gain = std::round(gain / h->m.txGain.step) * h->m.txGain.step;
    return e;
}
uhd_error uhd_usrp_get_tx_gain(uhd_usrp_handle h, size_t, const char*, double* out) { return *out = h->tx.gain, UHD_ERROR_NONE; }
uhd_error uhd_usrp_set_rx_agc(uhd_usrp_handle h, bool on, size_t chan) {
    const uhd_error e = call("usrp_set_rx_agc", std::string(on ? "on" : "off") + ", " + std::to_string(chan), h->m.agc);
    if (e == UHD_ERROR_NONE) h->agc = on;
    return e;
}
uhd_error uhd_usrp_get_rx_gain_range(uhd_usrp_handle h, const char*, size_t, uhd_meta_range_handle out) {
    return span("usrp_get_rx_gain_range", out, h->m.rxGain);
}
uhd_error uhd_usrp_get_tx_gain_range(uhd_usrp_handle h, const char*, size_t, uhd_meta_range_handle out) {
    return span("usrp_get_tx_gain_range", out, h->m.txGain);
}
uhd_error uhd_usrp_set_rx_bandwidth(uhd_usrp_handle, double hz, size_t chan) { return call("usrp_set_rx_bandwidth", at(hz, chan)); }
uhd_error uhd_usrp_set_tx_bandwidth(uhd_usrp_handle, double hz, size_t chan) { return call("usrp_set_tx_bandwidth", at(hz, chan)); }
uhd_error uhd_usrp_get_rx_bandwidth_range(uhd_usrp_handle h, size_t, uhd_meta_range_handle out) {
    return span("usrp_get_rx_bandwidth_range", out, h->m.bandwidth);
}

uhd_error uhd_rx_streamer_make(uhd_rx_streamer_handle* h) { return *h = new uhd_rx_streamer, UHD_ERROR_NONE; }
uhd_error uhd_rx_streamer_free(uhd_rx_streamer_handle* h) {
    if ((*h)->running) {
        fprintf(stderr, "uhd_sim: the streamer is freed while it receives\n");
        abort();
    }
    delete *h;
    *h = nullptr;
    return UHD_ERROR_NONE;
}
uhd_error uhd_tx_streamer_make(uhd_tx_streamer_handle* h) { return *h = new uhd_tx_streamer, UHD_ERROR_NONE; }
uhd_error uhd_tx_streamer_free(uhd_tx_streamer_handle* h) {
    delete *h;
    *h = nullptr;
    return UHD_ERROR_NONE;
}
static std::string streamArgs(const uhd_stream_args_t* a) {
    return std::string(a->cpu_format) + ", " + a->otw_format + ", '" + a->args + "', " + std::to_string(a->n_channels) + ", " +
           std::to_string(a->channel_list[0]);
}
uhd_error uhd_usrp_get_rx_stream(uhd_usrp_handle h, uhd_stream_args_t* a, uhd_rx_streamer_handle out) {
    const uhd_error e = call("usrp_get_rx_stream", streamArgs(a), strcmp(a->cpu_format, "sc16") == 0);
    if (e == UHD_ERROR_NONE) out->usrp = h;
    return e;
}
uhd_error uhd_usrp_get_tx_stream(uhd_usrp_handle h, uhd_stream_args_t* a, uhd_tx_streamer_handle out) {
    const uhd_error e = call("usrp_get_tx_stream", streamArgs(a), strcmp(a->cpu_format, "fc32") == 0);
    if (e == UHD_ERROR_NONE) out->usrp = h;
    return e;
}
uhd_error uhd_rx_streamer_max_num_samps(uhd_rx_streamer_handle, size_t* n) { return *n = kPacket, UHD_ERROR_NONE; }
uhd_error uhd_tx_streamer_max_num_samps(uhd_tx_streamer_handle, size_t* n) { return *n = kPacket, UHD_ERROR_NONE; }

uhd_error uhd_rx_streamer_issue_stream_cmd(uhd_rx_streamer_handle h, const uhd_stream_cmd_t* c) {
    const bool on = c->stream_mode == UHD_STREAM_MODE_START_CONTINUOUS;
    const uhd_error e = call(on ? "rx_streamer_issue_stream_cmd" : "stop", c->stream_now ? "now" : "later");
    if (e != UHD_ERROR_NONE) return e;
    if (on) h->sent = h->lost = h->packets = 0;
    h->start = Clock::now();
    h->running = on;
    return e;
}
uhd_error uhd_rx_streamer_recv(uhd_rx_streamer_handle h, void** to, size_t n, uhd_rx_metadata_handle* md, double, bool, size_t* got) {
    *got = 0;
    SimRxMetadata& m = own<SimRxMetadata>(*md);
    m = {};
    const uhd_error e = result("rx_streamer_recv", true);
    if (e != UHD_ERROR_NONE) return e;
    if (!h->running || unplugged(h->start)) {
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
        m.error = UHD_RX_METADATA_ERROR_CODE_TIMEOUT;
        return e;
    }
    const int64_t overrun = every("_OVERRUN");
    if (overrun > 0 && h->packets > 0 && h->packets % overrun == 0 && !h->reported) {
        h->reported = true;
        h->lost += 5000;
        m.error = UHD_RX_METADATA_ERROR_CODE_OVERFLOW;
        return e;
    }
    h->reported = false;
    const double rate = h->usrp->rx.rate;
    n = std::min(n, kPacket);
    waitFor(h->start, (double)(h->sent + h->lost + (int64_t)n) / rate);
    const int64_t first = h->sent + h->lost;
    m.timed = true;
    m.whole = first / (int64_t)rate;
    m.part = (double)first / rate - (double)m.whole;
    const double off = kToneHz - h->usrp->rx.freq;
    const double step = std::fabs(off) < rate / 2 ? 2 * kPi * off / rate : 0;
    const double db = h->usrp->agc ? -20 : -60 + h->usrp->rx.gain;
    const double a = step == 0 ? 0 : std::min(32000.0, 32768 * std::pow(10, db / 20));
    int16_t* out = (int16_t*)to[0];
    for (size_t i = 0; i < n; ++i) {
        h->noise = h->noise * 1664525u + 1013904223u;
        out[2 * i] = (int16_t)std::lround(a * std::cos(h->phase) + ((h->noise >> 24) & 1));
        out[2 * i + 1] = (int16_t)std::lround(a * std::sin(h->phase) + ((h->noise >> 25) & 1));
        h->phase = std::fmod(h->phase + step, 2 * kPi);
    }
    h->sent += (int64_t)n;
    ++h->packets;
    *got = n;
    return e;
}

uhd_error uhd_rx_metadata_make(uhd_rx_metadata_handle* h) {
    *h = reinterpret_cast<uhd_rx_metadata_handle>(new SimRxMetadata);
    return UHD_ERROR_NONE;
}
uhd_error uhd_rx_metadata_free(uhd_rx_metadata_handle* h) { return release<SimRxMetadata>(h), UHD_ERROR_NONE; }
uhd_error uhd_rx_metadata_error_code(uhd_rx_metadata_handle h, uhd_rx_metadata_error_code_t* out) {
    *out = own<SimRxMetadata>(h).error;
    return UHD_ERROR_NONE;
}
uhd_error uhd_rx_metadata_has_time_spec(uhd_rx_metadata_handle h, bool* out) {
    *out = own<SimRxMetadata>(h).timed;
    return UHD_ERROR_NONE;
}
uhd_error uhd_rx_metadata_time_spec(uhd_rx_metadata_handle h, int64_t* whole, double* part) {
    *whole = own<SimRxMetadata>(h).whole;
    *part = own<SimRxMetadata>(h).part;
    return UHD_ERROR_NONE;
}

uhd_error uhd_tx_metadata_make(uhd_tx_metadata_handle* h, bool, int64_t, double, bool first, bool end) {
    *h = reinterpret_cast<uhd_tx_metadata_handle>(new SimTxMetadata{first, end});
    return UHD_ERROR_NONE;
}
uhd_error uhd_tx_metadata_free(uhd_tx_metadata_handle* h) { return release<SimTxMetadata>(h), UHD_ERROR_NONE; }

uhd_error uhd_tx_streamer_send(uhd_tx_streamer_handle h, const void** from, size_t n, uhd_tx_metadata_handle* md, double, size_t* sent) {
    *sent = 0;
    const SimTxMetadata& m = own<SimTxMetadata>(*md);
    if (m.last) {
        simLog(kSim, "end of burst", std::to_string(n), 0);
        std::lock_guard<std::mutex> lk(stateM);
        txState.burst = false;
        return UHD_ERROR_NONE;
    }
    const uhd_error e = result("tx_streamer_send", true);
    if (e != UHD_ERROR_NONE) return e;
    if (m.first) {
        simLog(kSim, "start of burst", "", 0);
        h->start = Clock::now();
        h->sent = h->packets = h->underruns = 0;
    }
    if (unplugged(h->start)) {
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
        return e;
    }
    const double rate = h->usrp->tx.rate;
    n = std::min(n, kPacket);
    // The device has room for 10 ms.
    waitFor(h->start, (double)h->sent / rate - 0.01);
    const std::complex<float>* x = (const std::complex<float>*)from[0];
    std::complex<double> turn = 0;
    double power = 0;
    int64_t outside = 0;
    for (size_t i = 0; i < n; ++i) {
        power += std::norm(x[i]);
        outside += std::fabs(x[i].real()) > 1 || std::fabs(x[i].imag()) > 1;
        if (i) turn += std::complex<double>(x[i]) * std::conj(std::complex<double>(x[i - 1]));
    }
    h->sent += (int64_t)n;
    ++h->packets;
    const int64_t under = every("_UNDERRUN");
    if (under > 0 && h->packets % under == 0) ++h->underruns;
    *sent = n;
    std::lock_guard<std::mutex> lk(stateM);
    txState.burst = true;
    txState.freq = h->usrp->tx.freq;
    txState.rate = rate;
    txState.gain = h->usrp->tx.gain;
    txState.samples += (int64_t)n;
    txState.outside += outside;
    txState.level = 10 * std::log10(power / (double)n + 1e-12);
    txState.offset = std::arg(turn) * rate / (2 * kPi);
    return e;
}
uhd_error uhd_tx_streamer_recv_async_msg(uhd_tx_streamer_handle h, uhd_async_metadata_handle* md, double, bool* valid) {
    *valid = h->underruns > 0;
    if (!*valid) return UHD_ERROR_NONE;
    --h->underruns;
    own<SimAsync>(*md).code = UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW;
    return UHD_ERROR_NONE;
}
uhd_error uhd_async_metadata_make(uhd_async_metadata_handle* h) {
    *h = reinterpret_cast<uhd_async_metadata_handle>(new SimAsync);
    return UHD_ERROR_NONE;
}
uhd_error uhd_async_metadata_free(uhd_async_metadata_handle* h) { return release<SimAsync>(h), UHD_ERROR_NONE; }
uhd_error uhd_async_metadata_event_code(uhd_async_metadata_handle h, uhd_async_metadata_event_code_t* out) {
    *out = own<SimAsync>(h).code;
    return UHD_ERROR_NONE;
}
}
