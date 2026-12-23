// Compares the C++ radio drivers with their Rust port on a simulated library (rust/sim):
// both get the same random settings, devices and failures. The calls to the library, the
// texts, the log lines and the samples must be the same.
//
//   parity_radio [--seconds S] [--seed N] [GROUP...]
//
// Exit status is nonzero when anything differs.
#include <algorithm>
#include <chrono>
#include <cmath>
#include <complex>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <functional>
#include <iterator>
#include <mutex>
#include <random>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include "common/log.h"
#include "common/os.h"
#include "device/sdr_device.h"
#include "radio.h"
#ifdef WVT_HAVE_SKIQ
#include "sidekiq_api.h"  // the simulator's, for skiq_sim_tx_state
#endif

#ifdef WVT_HAVE_UHD
#include "../sim/uhd_sim.h"
#endif

namespace {
using Clock = std::chrono::steady_clock;

std::mt19937_64 rng;
size_t below(size_t n) { return (size_t)(rng() % n); }
bool chance(int percent) { return (int)below(100) < percent; }
template <class T>
T pick(std::initializer_list<T> v) { return v.begin()[below(v.size())]; }

std::string callsPath, logPath;
FILE* logStream = nullptr;
double seconds = 1.5;
bool unplugged = false;  // the simulator ends its streams

std::string fileText(const std::string& path) {
    std::ifstream in(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>()};
}
std::string num(double v) {
    char s[64];
    snprintf(s, sizeof s, "%.17g", v);
    return s;
}

// Empties a file that something else has open for appending.
void clearFile(const std::string& path) { std::ofstream(path, std::ios::binary | std::ios::trunc); }

// What a run did, as text.
struct Run {
    std::string text;
    void line(const std::string& what, const std::string& v) { text += what + ": " + v + "\n"; }
    void list(const std::vector<DeviceInfo>& v) {
        for (const auto& d : v) line("device", d.driver + " | " + d.args + " | " + d.label + " | " + d.product + " | " + d.serial);
    }
    void state(const SdrDevice& d) {
        const GainRange g = d.gainRange();
        std::string steps;
        for (double s : g.steps) steps += " " + num(s);
        line("state", num(d.centerFreq()) + " " + num(d.sampleRate()) + " " + formatName(d.format()) + " '" + d.description() +
                          "' '" + d.notes() + "' '" + d.fatalError() + "' " + (d.usesRetuneMark() ? "marks" : "no marks"));
        line("gains", num(g.min) + " " + num(g.max) + " " + num(g.step) + (g.agc ? " agc " : " ") + g.label + " " + g.unit + steps);
    }
};

// The mean power in dB, for a simulator whose noise goes on from one run to the next. The
// levels are whole numbers or far from the next one.
std::string power(const std::string& ci16) {
    double sum = 0;
    const size_t n = ci16.size() / 2;
    for (size_t i = 0; i < n; ++i) {
        int16_t v;
        memcpy(&v, ci16.data() + 2 * i, 2);
        sum += (double)v * v;
    }
    const double db = 10 * std::log10(sum / (double)std::max<size_t>(1, n / 2) / (32767.0 * 32767.0) + 1e-12);
    return db < -85 ? "silence" : std::to_string((int)std::floor(db + 0.3)) + " dB";
}

struct Step {
    int kind;
    double value;
};

// Starts the stream and takes its first `want` bytes. Gives them as text, or the error that
// ended the stream. `restarts`: a change of the device starts its stream again, so `during`
// is done, and the samples after it count too.
// A device that will be unplugged streams until then: what comes first would depend on the time.
std::string stream(SdrDevice& d, size_t want, bool restarts, const Step& during) {
    if (unplugged) want = (size_t)1 << 40;
    std::mutex m;
    std::condition_variable cv;
    std::string got, gaps, err;
    d.setRetuneMark([&](double fc) {
        std::lock_guard<std::mutex> lk(m);
        gaps += " mark " + num(fc);
    });
    const bool ok = d.start(
        [&](const uint8_t* p, int64_t n) {
            std::lock_guard<std::mutex> lk(m);
            if (got.size() < want) got.append((const char*)p, (size_t)n * (size_t)formatBytesPerSample(d.format()));
            cv.notify_one();
        },
        [&](int64_t lost, const char* why) {
            std::lock_guard<std::mutex> lk(m);
            gaps += " gap " + std::to_string(lost) + " " + why;
        },
        err);
    if (!ok) {
        d.setRetuneMark({});
        return "error: " + err;
    }
    const auto wait = [&] {
        std::unique_lock<std::mutex> lk(m);
        const auto end = Clock::now() + std::chrono::seconds(5);
        while (got.size() < want && Clock::now() < end && d.fatalError().empty()) cv.wait_for(lk, std::chrono::milliseconds(5));
    };
    wait();
    std::string before;
    if (restarts && d.fatalError().empty()) {
        before = power(got) + ", then " + (during.kind == 0 ? "tuned" : "level") + " " + num(during.value) + ": ";
        const bool changed = during.kind == 0 ? d.setCenterFreq(during.value, err) : d.setGain(false, during.value, err);
        before += changed ? "ok " : err + " ";
        // The first delivery can have samples from before the change.
        for (int k = 0; k < 2; ++k) {
            {
                std::lock_guard<std::mutex> lk(m);
                got.clear();
            }
            wait();
        }
    }
    const std::string fatal = d.fatalError();
    d.stop();
    d.setRetuneMark({});
    if (fatal.empty() && got.size() < want) return before + "too few samples";
    if (restarts) return before + (fatal.empty() ? power(got) : fatal) + gaps + " streamed";
    const size_t n = std::min(want, got.size());
    return std::to_string(n) + " bytes, hash " + std::to_string(std::hash<std::string>()(got.substr(0, n))) + gaps + " " + fatal + " streamed";
}

using Open = std::function<std::unique_ptr<SdrDevice>(const StreamConfig&, std::string&)>;
using List = std::function<void(std::vector<DeviceInfo>&)>;

struct Driver {
    std::string name;
    Open cpp, rust;
    List cppList, rustList;
    std::string sim;                          // the variables of the simulator begin with this
    bool restarts;                            // a change of the device starts its stream again
    std::vector<double> fcs;                  // to tune to
    std::function<StreamConfig()> settings;   // random settings, and the environment
    // In place of all this: makes a random session, which runs with one of the drivers.
    std::function<std::function<void(Run&, bool rust)>()> session;
};

// The log has times in it, and what depends on them: "12 ms" becomes "# ms".
std::string maskTimes(const std::string& s) {
    std::string out;
    for (size_t i = 0; i < s.size();) {
        size_t j = i;
        while (j < s.size() && isdigit((unsigned char)s[j])) ++j;
        const auto unit = [&](const char* u) { return s.compare(j, strlen(u), u) == 0; };
        if (j > i && (unit(" ms") || unit(" samples, ") || unit(" underruns"))) out += '#';
        else out += s.substr(i, std::max<size_t>(j - i, 1));
        i = std::max(j, i + 1);
    }
    return out;
}

// What `play` did, with the calls to the library and the log.
template <class F>
std::string recorded(F play) {
    clearFile(callsPath);
    fflush(logStream);
    clearFile(logPath);
    Run r;
    play(r);
    logFlush();
    fflush(logStream);
    return r.text + "calls:\n" + fileText(callsPath) + "log:\n" + maskTimes(fileText(logPath));
}

void play(Run& r, const Open& open, const List& list, bool restarts, const StreamConfig& c, const std::vector<Step>& steps) {
    std::vector<DeviceInfo> all;
    list(all);
    r.list(all);
    std::string err;
    if (auto d = open(c, err)) {
        r.state(*d);
        for (const Step& s : steps) {
            err.clear();
            bool ok = true;
            switch (s.kind) {
                case 0: ok = d->setCenterFreq(s.value, err); break;
                case 1: ok = d->setGain(false, s.value, err); break;
                case 2: ok = d->setGain(true, s.value, err); break;
                default: r.line("stream", stream(*d, (size_t)s.value, restarts, steps.back())); break;
            }
            r.line("step " + std::to_string(s.kind) + " " + num(s.value), ok ? "ok" : err);
            r.state(*d);
        }
    } else {
        r.line("error", err);
    }
}

void setOrUnset(const std::string& name, const std::string& v) {
    if (v.empty()) os::unsetEnv(name.c_str());
    else os::setEnv(name.c_str(), v.c_str());
}

StreamConfig bbSettings() {
    const std::string v = "WVT_BB_SIM";
    setOrUnset(v + "_NONE", chance(5) ? "1" : "");
    setOrUnset(v + "_FAIL",
               chance(70) ? "" : pick<std::string>({"OpenDevice", "GetSerialNumber", "GetDeviceType", "GetSerialNumberList2", "ConfigureIO",
                                                    "ConfigureIQDataType", "ConfigureIQCenter", "ConfigureRefLevel", "ConfigureGainAtten",
                                                    "ConfigureIQ", "Initiate", "QueryIQParameters", "GetIQUnpacked"}));
    unplugged = chance(10);
    setOrUnset(v + "_UNPLUG", unplugged ? "0.02" : "");
    StreamConfig c;
    c.driver = "bb";
    c.args = pick<std::string>({"", "", "", "", "12345678", "12345678", "999", "abc", "0", "-1", "12x"});
    c.fc = pick<double>({100e6, 100e6, 100.1e6, 2.4e9, 9e3, 6.4e9, 7e9, 0});
    c.rate = pick<double>({40e6, 10e6, 9e6, 2.5e6, 1.25e6, 625e3, 1e6});
    c.gain = pick<double>({-20, -20, 0, 20, 30, -40, -130, -200});
    c.bandwidth = chance(60) ? 0 : pick<double>({50e6, 1e6, 200e3, 27e6});
    c.bbAtten = (int)below(7) - 2;
    c.bbAmp = (int)below(7) - 2;
    c.extRef = chance(30);
    return c;
}

StreamConfig rtlsdrSettings() {
    const std::string v = "WVT_RTLSDR_SIM";
    setOrUnset(v, pick<std::string>({"", "", "none", "A,B", "-", "7,7,-,1"}));
    setOrUnset(v + "_FAIL",
               chance(70) ? "" : pick<std::string>({"open", "set_freq_correction", "set_direct_sampling", "set_bias_tee", "set_sample_rate",
                                                    "set_center_freq", "set_tuner_gain_mode", "set_tuner_gain", "get_tuner_gains",
                                                    "reset_buffer", "read_async"}));
    unplugged = chance(10);
    setOrUnset(v + "_UNPLUG", unplugged ? "0.02" : "");
    StreamConfig c;
    c.driver = "rtlsdr";
    c.args = pick<std::string>({"", "", "", "A", "B", "1", "0", "7", "3", "x", "-1", "00000001"});
    c.fc = pick<double>({100e6, 100e6, 7.1e6, 1.09e9, 1.7661e9, 2e9, -1, 5e9, 433.92e6 + 0.5});
    c.rate = pick<double>({2.4e6, 2.4e6, 3.2e6, 1e6, 2.048e6, 250e3, 1.23456789e6, 5e6});
    c.agc = chance(20);
    c.gain = pick<double>({30, 0, 49.6, 100, -5, 14.05, 20.7});
    c.biasTee = chance(20);
    c.directSampling = chance(70) ? 0 : (int)below(3);
    c.ppm = chance(70) ? 0 : (int)below(201) - 100;
    return c;
}

#ifdef WVT_HAVE_SKIQ
// The receiver and the transmitter of one card, in any order.
std::function<void(Run&, bool)> skiqSession() {
    const std::string v = "WVT_SKIQ_SIM";
    const bool x4 = chance(45), usb = chance(20);
    setOrUnset(v + "_PART", x4 ? "x4" : "");
    setOrUnset(v + "_USB", usb ? "1" : "");
    setOrUnset(v + "_NONE", chance(3) ? "1" : "");
    setOrUnset(v + "_BUSY", chance(3) ? "4242" : "");
    setOrUnset(v + "_FAIL",
               chance(65) ? "" : pick<std::string>({
        "get_cards", "is_card_avail", "init", "read_parameters", "read_rf_port_config_avail", "read_rf_port_config",
        "write_ref_clock_select", "write_iq_order_mode", "read_num_rx_chans", "read_rx_rf_ports_avail_for_hdl", "write_chan_mode",
        "write_rf_port_config", "write_rf_port_operation", "write_rx_rf_port_for_hdl", "read_rx_rf_port_for_hdl",
        "write_rx_sample_rate_and_bandwidth", "read_rx_sample_rate_and_bandwidth", "write_rx_LO_freq", "read_rx_LO_freq",
        "read_rx_gain_index_range", "write_rx_gain_mode", "write_rx_gain", "set_rx_transfer_timeout", "get_rx_transfer_timeout",
        "start_rx_streaming", "receive", "read_num_tx_chans", "read_tx_rf_ports_avail_for_hdl", "write_tx_rf_port_for_hdl",
        "read_tx_rf_port_for_hdl", "write_tx_sample_rate_and_bandwidth", "read_tx_sample_rate_and_bandwidth", "write_tx_LO_freq",
        "read_tx_LO_freq", "write_tx_attenuation", "write_tx_data_flow_mode", "write_tx_block_size", "start_tx_streaming", "transmit"}));
    unplugged = chance(7);
    setOrUnset(v + "_UNPLUG", unplugged ? "0.02" : "");

    const auto args = [] { return pick<std::string>({"", "", "", "", "", "WVT01", "#0", "#5", "#x", "#", "#32", "NOPE1"}); };
    const auto rate = [] { return pick<double>({2e6, 2e6, 2e6, 2e6, 2e6, 2e6, 4e6, 233e3, 100e6, 1e5}); };
    const auto fc = [] { return pick<double>({100e6, 100e6, 100e6, 100.1e6, 2.4e9, 5.9e9 + 0.4, 10e6, 7e9, -5}); };
    const auto wide = [] { return pick<double>({0, 0, 0, 1e6, 500e3}); };
    struct Op {
        int kind;
        double value;
        StreamConfig rx;
        TxConfig tx;
    };
    std::vector<Op> ops;
    for (size_t k = 2 + below(8); k > 0; --k) {
        Op o{ops.size() < 2 ? (int)below(2) : (int)below(14), 0, {}, {}};
        switch (o.kind) {
            case 4: case 6: o.value = fc(); break;
            case 5: case 7: o.value = pick<double>({0, 10, 30, 30.3, 61, 100, -5, 89.75, 5.1}); break;
            case 10: case 11: o.value = pick<double>({0.5, 1, 0.1, 0}); break;
            default: break;
        }
        o.rx.driver = o.tx.driver = "skiq";
        o.rx.args = args(), o.tx.args = args();
        o.rx.rate = rate(), o.tx.rate = rate();
        o.rx.fc = fc(), o.tx.fc = fc();
        o.rx.bandwidth = wide(), o.tx.bandwidth = wide();
        o.rx.gain = pick<double>({30, 0, 10.2, 100, -5}), o.tx.gain = pick<double>({30, 0, 10.2, 200, -5});
        o.rx.agc = chance(20);
        o.rx.extRef = chance(10);
        o.tx.ref = pick<std::string>({"", "", "", "", "", "internal", "external", "gpsdo"});
        o.rx.antenna = pick<std::string>({"", "", "", "J1", "j2", "J1 (RX A1)", "J1 (TRX A1)", "J3 (RX B1)", "j2 (rx a2)", "J9"});
        o.tx.antenna = pick<std::string>({"", "", "", "J1", "J1 (TX A1)", "j1 (trx a1)", "J7", "J6 (TX A2)", "j8", "J9"});
        ops.push_back(o);
    }

    return [ops, usb](Run& r, bool rust) {
        std::unique_ptr<SdrDevice> rx;
        std::unique_ptr<SdrTx> tx;
        double phase = 0;
        const auto list = [&] {
            std::vector<DeviceInfo> all;
            if (rust) rust::listRadios("skiq", all);
            else enumerateSkiq(all);
            r.list(all);
        };
        const auto rxState = [&] {
            // Over USB the card is asked for an overload at times, so the note depends on the time.
            const size_t from = r.text.size();
            r.state(*rx);
            const std::string note = "RF overload (input above 0 dBm)";
            for (size_t at; usb && (at = r.text.find(note, from)) != std::string::npos;) {
                const bool more = r.text.compare(at - 2, 2, "; ") == 0;
                r.text.erase(at - (more ? 2 : 0), note.size() + (more ? 2 : 0));
            }
            const DeviceCaps c = rx->caps();
            std::string ports;
            for (const auto& a : c.antennas) ports += " " + a;
            r.line("caps", c.product + (c.usb ? " USB " : " ") + num(c.freq.min) + " " + num(c.freq.max) + " " + num(c.rate.min) + " " +
                               num(c.rate.max) + ports);
        };
        const auto txState = [&] {
            const GainRange g = tx->gainRange();
            r.line("tx state", num(tx->centerFreq()) + " " + num(tx->sampleRate()) + " " + num(tx->gain()) + " '" + tx->description() +
                                   "' '" + tx->antenna() + "' '" + tx->notes() + "' '" + tx->fatalError() + "' " + num(g.min) + " " +
                                   num(g.max) + " " + num(g.step) + (g.agc ? " agc" : ""));
        };
        // The state of the simulated transmitter after some blocks.
        const auto send = [&](double amplitude) {
            std::string err;
            const double w = 2 * M_PI * 50e3 / tx->sampleRate();
            const bool ok = tx->start(
                [&phase, w, amplitude](std::complex<float>* out, int64_t n) {
                    for (int64_t i = 0; i < n; ++i, phase = std::fmod(phase + w, 2 * M_PI)) out[i] = std::polar((float)amplitude, (float)phase);
                },
                err);
            if (!ok) return "error: " + err;
            const int64_t want = unplugged ? INT64_MAX : tx->stats().sent + 20000;
            const auto end = Clock::now() + std::chrono::seconds(5);
            while (tx->stats().sent < want && tx->fatalError().empty() && Clock::now() < end)
                std::this_thread::sleep_for(std::chrono::milliseconds(1));
            if (const std::string fatal = tx->fatalError(); !fatal.empty()) return fatal;
            skiq_sim_tx_state_t s{};
            skiq_sim_tx_state(&s);
            return "handle " + std::to_string(s.hdl) + " port " + std::to_string(s.port) + (s.trxTransmit ? " trx " : " ") + num((double)s.lo) +
                   " " + std::to_string(s.rate) + " attenuation " + std::to_string(s.atten) + " outside " + std::to_string(s.outOfRange) +
                   (amplitude > 0 ? " level " + num(std::floor(s.levelDbfs + 0.3)) + " offset " + num(std::round(s.offsetHz / 1e3)) : "") +
                   " streamed";
        };
        const auto receive = [&] { return stream(*rx, 8000, true, {1, 20}); };
        list();
        for (const Op& o : ops) {
            std::string err;
            bool ok = true;
            const std::string name = "op " + std::to_string(o.kind) + " " + num(o.value);
            if (o.kind == 0 || o.kind == 2) {
                if (rx) continue;
                rx = rust ? rust::openRadio(o.rx, err) : openSkiqDevice(o.rx, err);
                // A second one is refused.
                std::string e2;
                if (rx && (rust ? rust::openRadio(o.rx, e2) : openSkiqDevice(o.rx, e2))) e2 = "opened twice";
                r.line("open rx", rx ? "ok, " + e2 : err);
            } else if (o.kind == 1 || o.kind == 3) {
                if (tx) continue;
                tx = rust ? rust::openTransmitter(o.tx, err) : openSkiqTx(o.tx, err);
                r.line("open tx", tx ? "ok" : err);
            } else if (o.kind == 12) {
                rx.reset();
            } else if (o.kind == 13) {
                tx.reset();
            } else if ((o.kind == 4 || o.kind == 5 || o.kind == 8 || o.kind == 9) && rx) {
                if (o.kind == 4) ok = rx->setCenterFreq(o.value, err);
                if (o.kind == 5) ok = rx->setGain(false, o.value, err);
                if (o.kind == 8) ok = rx->setGain(true, 0, err);
                if (o.kind == 9) r.line("stream", receive());
                r.line(name, ok ? "ok" : err);
            } else if ((o.kind == 6 || o.kind == 7 || o.kind == 10 || o.kind == 11) && tx) {
                if (o.kind == 6) ok = tx->setCenterFreq(o.value, err);
                if (o.kind == 7) ok = tx->setGain(o.value, err);
                if (o.kind >= 10) {
                    r.line("transmit", send(o.value));
                    // While it sends: a retune, another gain, and the receiver.
                    if (o.kind == 11 && tx->fatalError().empty()) {
                        ok = tx->setCenterFreq(o.tx.fc, err);
                        r.line("retuned", (ok ? "ok" : err) + (tx->setGain(o.tx.gain, err) ? "" : err));
                        if (rx) r.line("both", receive());
                        txState();
                    }
                    tx->stop();
                }
                r.line(name, ok ? "ok" : err);
            }
            if (rx) rxState();
            if (tx) txState();
        }
        list();
        // The last user closes the card.
        if (ops.size() % 2) rx.reset();
        tx.reset();
        rx.reset();
    };
}
#endif

#ifdef WVT_HAVE_UHD
// The receiver and the transmitter of one USRP, in any order.
std::function<void(Run&, bool)> uhdSession() {
    const std::string v = "WVT_UHD_SIM";
    const bool x310 = chance(40);
    setOrUnset(v, chance(3) ? "none" : x310 ? "X310" : "");
    setOrUnset(v + "_FAIL",
               chance(65) ? "" : pick<std::string>({
        "usrp_find", "usrp_make", "usrp_get_rx_info", "usrp_get_mboard_name", "usrp_set_clock_source", "usrp_get_clock_sources",
        "usrp_set_time_source", "usrp_set_rx_rate", "usrp_set_tx_rate", "usrp_get_rx_rates", "usrp_get_rx_antennas",
        "usrp_get_tx_antennas", "usrp_set_rx_antenna", "usrp_set_tx_antenna", "usrp_get_rx_freq_range", "usrp_get_tx_freq_range",
        "usrp_set_rx_freq", "usrp_set_tx_freq", "usrp_set_rx_gain", "usrp_set_tx_gain", "usrp_set_rx_agc", "usrp_get_rx_gain_range",
        "usrp_get_tx_gain_range", "usrp_set_rx_bandwidth", "usrp_set_tx_bandwidth", "usrp_get_rx_bandwidth_range",
        "usrp_get_rx_stream", "usrp_get_tx_stream", "rx_streamer_issue_stream_cmd", "rx_streamer_recv", "tx_streamer_send"}));
    const std::string off = chance(80) ? "" : pick<std::string>({"TX", "once"});
    setOrUnset(v + "_OFF", "");
    unplugged = chance(7);
    setOrUnset(v + "_UNPLUG", unplugged ? "0.02" : "");
    setOrUnset(v + "_OVERRUN", "");

    const auto args = [] {
        return pick<std::string>({"", "", "", "", "", "serial=31A2B3C", "addr=192.168.40.2", "serial=9", "type=b200,serial=31A2B3C", ",x"});
    };
    const auto rate = [] { return pick<double>({2e6, 2e6, 2e6, 2e6, 2e6, 4e6, 10e6, 3e6, 1e5, 100e6}); };
    const auto fc = [] { return pick<double>({100e6, 100e6, 100e6, 100.1e6, 2.4e9, 5.9e9 + 0.4, 1e6, 7e9, -5}); };
    const auto wide = [] { return pick<double>({0, 0, 0, 1e6, 500e3}); };
    const auto ref = [] { return pick<std::string>({"", "", "", "", "internal", "external", "gpsdo", "x"}); };
    const auto channel = [] { return pick<int>({0, 0, 0, 0, 0, 1, 1, 2, -1}); };
    const auto antenna = [] { return pick<std::string>({"", "", "", "TX/RX", "RX2", "J9"}); };
    struct Op {
        int kind;
        double value;
        StreamConfig rx;
        TxConfig tx;
    };
    std::vector<Op> ops;
    for (size_t k = 2 + below(8); k > 0; --k) {
        Op o{ops.size() < 2 ? (int)below(2) : (int)below(12), 0, {}, {}};
        if (o.kind == 4 || o.kind == 6) o.value = fc();
        if (o.kind == 5 || o.kind == 7) o.value = pick<double>({0, 10, 30, 30.3, 61, 100, -5, 89.75, 5.1});
        if (o.kind == 10) o.value = pick<double>({0.5, 1, 0.1, 0});
        if (o.kind == 11) o.value = (double)below(2);
        o.rx.driver = o.tx.driver = "uhd";
        o.rx.args = args(), o.tx.args = args();
        o.rx.rate = rate(), o.tx.rate = rate();
        o.rx.fc = fc(), o.tx.fc = fc();
        o.rx.bandwidth = wide(), o.tx.bandwidth = wide();
        o.rx.gain = pick<double>({30, 0, 10.2, 100, -5}), o.tx.gain = pick<double>({30, 0, 10.2, 200, -5});
        o.rx.agc = chance(20);
        o.rx.ref = ref(), o.tx.ref = ref();
        o.rx.channel = channel(), o.tx.channel = channel();
        o.rx.antenna = antenna(), o.tx.antenna = antenna();
        ops.push_back(o);
    }

    return [ops, off, v](Run& r, bool rust) {
        std::unique_ptr<SdrDevice> rx;
        std::unique_ptr<SdrTx> tx;
        double phase = 0;
        const auto list = [&] {
            std::vector<DeviceInfo> all;
            if (rust) rust::listRadios("uhd", all);
            else enumerateUhd(all);
            r.list(all);
        };
        const auto rxState = [&] {
            r.state(*rx);
            const DeviceCaps c = rx->caps();
            std::string names;
            for (const auto& a : c.antennas) names += " " + a;
            for (const auto& a : c.refs) names += " " + a;
            for (const Range& g : {c.freq, c.rate, c.bandwidth}) names += " " + num(g.min) + "-" + num(g.max);
            r.line("caps", c.product + (c.usb ? " USB " : " ") + std::to_string(c.channels) + names);
        };
        const auto txState = [&] {
            const GainRange g = tx->gainRange();
            r.line("tx state", num(tx->centerFreq()) + " " + num(tx->sampleRate()) + " " + num(tx->gain()) + " '" + tx->description() +
                                   "' '" + tx->antenna() + "' '" + tx->notes() + "' '" + tx->fatalError() + "' " + num(g.min) + " " +
                                   num(g.max) + " " + num(g.step) + (g.agc ? " agc" : ""));
        };
        const auto wait = [&](int64_t more) {
            const int64_t want = unplugged ? INT64_MAX : tx->stats().sent + more;
            const auto end = Clock::now() + std::chrono::seconds(5);
            while (tx->stats().sent < want && tx->fatalError().empty() && Clock::now() < end)
                std::this_thread::sleep_for(std::chrono::milliseconds(1));
        };
        list();
        for (const Op& o : ops) {
            std::string err;
            bool ok = true;
            const std::string name = "op " + std::to_string(o.kind) + " " + num(o.value);
            if (o.kind == 0 || o.kind == 2) {
                if (rx) continue;
                rx = rust ? rust::openRadio(o.rx, err) : openUhdDevice(o.rx, err);
                r.line("open rx", rx ? "ok" : err);
            } else if (o.kind == 1 || o.kind == 3) {
                if (tx) continue;
                tx = rust ? rust::openTransmitter(o.tx, err) : openUhdTx(o.tx, err);
                r.line("open tx", tx ? "ok" : err);
            } else if (o.kind == 11) {
                (o.value > 0 || !tx) ? rx.reset() : tx.reset();
            } else if ((o.kind == 4 || o.kind == 5 || o.kind == 8 || o.kind == 9) && rx) {
                if (o.kind == 4) ok = rx->setCenterFreq(o.value, err);
                if (o.kind == 5) ok = rx->setGain(false, o.value, err);
                if (o.kind == 8) ok = rx->setGain(true, 0, err);
                if (o.kind == 9) r.line("stream", stream(*rx, 16000, true, {1, 20}));
                r.line(name, ok ? "ok" : err);
            } else if ((o.kind == 6 || o.kind == 7 || o.kind == 10) && tx) {
                if (o.kind == 6) ok = tx->setCenterFreq(o.value, err);
                if (o.kind == 7) ok = tx->setGain(o.value, err);
                // After an error nothing starts it again: whether a packet still goes out is chance.
                if (o.kind == 10 && tx->fatalError().empty()) {
                    const double w = 2 * M_PI * 50e3 / tx->sampleRate();
                    const float a = (float)o.value;
                    ok = tx->start(
                        [&phase, w, a](std::complex<float>* out, int64_t n) {
                            for (int64_t i = 0; i < n; ++i, phase = std::fmod(phase + w, 2 * M_PI)) out[i] = std::polar(a, (float)phase);
                        },
                        err);
                    wait(20000);
                    uhd_sim_tx_state_t s{};
                    uhd_sim_tx_state(&s);
                    if (tx->fatalError().empty())
                        r.line("sent", num(s.freq) + " " + num(s.rate) + " " + num(s.gain) + " outside " + std::to_string(s.outside) +
                                           (a > 0 ? " level " + num(std::floor(s.level + 0.3)) + " offset " + num(std::round(s.offset / 1e3)) : "") +
                                           " streamed");
                    if (tx->fatalError().empty()) {
                        // While it sends: a retune, perhaps to another frequency than asked, and a gain.
                        setOrUnset(v + "_OFF", off);
                        ok = tx->setCenterFreq(o.tx.fc, err);
                        setOrUnset(v + "_OFF", "");
                        // After an error it goes quiet by itself, on its own thread.
                        const auto end = Clock::now() + std::chrono::seconds(5);
                        for (s.burst = true; !tx->fatalError().empty() && s.burst && Clock::now() < end; uhd_sim_tx_state(&s))
                            std::this_thread::sleep_for(std::chrono::microseconds(200));
                        r.line("retuned", (ok ? "ok" : err) + (tx->setGain(o.tx.gain, err) ? "" : err));
                        if (rx && tx->fatalError().empty()) r.line("both", stream(*rx, 16000, true, {1, 20}));
                        txState();
                    }
                    tx->stop();
                    uhd_sim_tx_state(&s);
                    r.line("stopped", s.burst ? "still sends" : "quiet");
                }
                r.line(name, ok ? "ok" : err);
            }
            if (rx) rxState();
            if (tx) txState();
        }
        list();
        if (ops.size() % 2) rx.reset();
        tx.reset();
        rx.reset();
    };
}
#endif

const std::vector<Driver> drivers = {
#ifdef WVT_HAVE_RTLSDR
    {"rtlsdr", openRtlSdrDevice, rust::openRadio, enumerateRtlSdr,
     [](std::vector<DeviceInfo>& out) { rust::listRadios("rtlsdr", out); }, "WVT_RTLSDR_SIM", false,
     {100.1e6, 99.9e6, 2e9, -5, 868e6}, rtlsdrSettings, {}},
#endif
#ifdef WVT_HAVE_BB
    {"bb", openBbDevice, rust::openRadio, enumerateBb, [](std::vector<DeviceInfo>& out) { rust::listRadios("bb", out); },
     "WVT_BB_SIM", true, {100.1e6, 100e6, 7e9, -5, 868e6, 5.8e9}, bbSettings, {}},
#endif
#ifdef WVT_HAVE_UHD
    {"uhd", {}, {}, {}, {}, "WVT_UHD_SIM", false, {}, {}, uhdSession},
#endif
#ifdef WVT_HAVE_SKIQ
    {"skiq", {}, {}, {}, {}, "WVT_SKIQ_SIM", false, {}, {}, skiqSession},
#endif
};
}  // namespace

int main(int argc, char** argv) {
    std::vector<std::string> chosen;
    uint64_t seed = 1;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        if (a == "--seconds" && i + 1 < argc) seconds = atof(argv[++i]);
        else if (a == "--seed" && i + 1 < argc) seed = strtoull(argv[++i], nullptr, 10);
        else chosen.push_back(a);
    }
    const std::string base = os::joinPath(os::tempDir(), "wvt_parity_radio_" + std::to_string(os::processId()));
    callsPath = base + "_calls";
    logPath = base + "_log";
    logStream = fopen(logPath.c_str(), "ab");
    if (!logStream) {
        printf("cannot write %s\n", logPath.c_str());
        return 1;
    }
    LogConfig lc;
    lc.console = LogLevel::Debug;
    lc.file = false;
    lc.consoleStream = logStream;
    logInit(lc);

    bool failed = false;
    size_t known = 0;
    for (const Driver& d : drivers) {
        if (!chosen.empty() && std::find(chosen.begin(), chosen.end(), d.name) == chosen.end()) continue;
        ++known;
        rng.seed(seed);
        os::setEnv((d.sim + "_LOG").c_str(), callsPath.c_str());
        long compared = 0, opened = 0, streamed = 0, different = 0;
        // On a busy computer it goes on until something streamed.
        const auto start = Clock::now();
        const auto goesOn = [&] {
            const double t = std::chrono::duration<double>(Clock::now() - start).count();
            return t < seconds || (!streamed && t < seconds + 30);
        };
        while (goesOn()) {
            std::string cpp, rust;
            if (d.session) {
                const auto play = d.session();
                cpp = recorded([&](Run& r) { play(r, false); });
                rust = recorded([&](Run& r) { play(r, true); });
            }
            const StreamConfig c = d.session ? StreamConfig{} : d.settings();
            std::vector<Step> steps;
            for (size_t k = d.session ? 0 : below(4); k > 0; --k) {
                const int kind = (int)below(4);
                const double fc = d.fcs[below(d.fcs.size())];
                const double gain = d.restarts ? pick<double>({-20, 0, 20, -40, -130}) : (double)below(60) - 5;
                steps.push_back({kind, kind == 0 ? fc : kind == 3 ? pick<double>({1000, 40000}) : gain});
            }
            if (!d.session) {
                cpp = recorded([&](Run& r) { play(r, d.cpp, d.cppList, d.restarts, c, steps); });
                rust = recorded([&](Run& r) { play(r, d.rust, d.rustList, d.restarts, c, steps); });
            }
            ++compared;
            opened += cpp.find("state: ") != std::string::npos;
            streamed += cpp.find(" streamed") != std::string::npos;
            if (cpp != rust && ++different <= 5) printf("  [FAIL] %s\n--- C++\n%s--- Rust\n%s\n", d.name.c_str(), cpp.c_str(), rust.c_str());
        }
        printf("%-8s %6ld compared, %ld different (%ld opened, %ld streamed)\n", d.name.c_str(), compared, different, opened, streamed);
        failed = failed || different || !streamed;
    }
    logShutdown();
    fclose(logStream);
    os::removeFile(callsPath);
    os::removeFile(logPath);
    if (known < std::max<size_t>(1, chosen.size())) printf("unknown group\n");
    return failed || known < std::max<size_t>(1, chosen.size());
}
