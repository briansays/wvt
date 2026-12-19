#include "device/sdr_device.h"
#include "device/sdr_tx.h"

#include <algorithm>
#include <cctype>
#include <cmath>

#include "common/log.h"
#include "common/ui_util.h"

namespace {
constexpr double kBbBaseRate = 40e6;  // BB60 I/Q rate before decimation
#ifdef __APPLE__
constexpr int kBbMaxDecimation = 128;  // the macOS (ARM) bb_api decimates by 128 at most
#else
constexpr int kBbMaxDecimation = 8192;
#endif
}  // namespace

std::vector<std::string> sdrDrivers() {
    std::vector<std::string> d{"sim", "siggen"};
#ifdef WVT_HAVE_RTLSDR
    d.push_back("rtlsdr");
#endif
#ifdef WVT_HAVE_UHD
    d.push_back("uhd");
#endif
#ifdef WVT_HAVE_BB
    d.push_back("bb");
#endif
#ifdef WVT_HAVE_SKIQ
    d.push_back("skiq");
#endif
#ifdef WVT_HAVE_STREAM_DEVICE
    d.push_back("zmq");  // TCP without libzmq (issue #157)
#endif
    return d;
}

namespace {
constexpr double kUsrpMaxRate = 500e6;
constexpr double kSkiqMaxRate = 250e6;  // X2 / X4: 245.76 MS/s
}  // namespace

std::vector<std::pair<std::string, std::string>> parseDeviceArgs(const std::string& args) {
    std::vector<std::pair<std::string, std::string>> out;
    size_t i = 0;
    while (i < args.size()) {
        size_t j = args.find(',', i);
        if (j == std::string::npos) j = args.size();
        const std::string kv = args.substr(i, j - i);
        const size_t e = kv.find('=');
        if (e != std::string::npos) out.emplace_back(kv.substr(0, e), kv.substr(e + 1));
        else if (!kv.empty()) out.emplace_back(kv, "");
        i = j + 1;
    }
    return out;
}

DeviceInfo uhdDeviceInfo(const std::string& found) {
    std::string type, addr, serial, product, name;
    for (const auto& [k, v] : parseDeviceArgs(found)) {
        if (k == "type") type = v;
        else if (k == "addr") addr = v;
        else if (k == "serial") serial = v;
        else if (k == "product") product = v;
        else if (k == "name") name = v;
    }
    if (product.empty()) product = type.empty() ? "USRP" : type;
    // A network device is reached by its address (a serial would make UHD search
    // every interface again); a USB device by its serial.
    std::string args = !addr.empty() ? "addr=" + addr : !serial.empty() ? "serial=" + serial : found;
    std::string label = "USRP " + product, detail;
    if (!addr.empty()) detail = addr;
    if (!serial.empty()) detail += (detail.empty() ? "serial " : ", serial ") + serial;
    if (!name.empty()) detail += (detail.empty() ? "" : ", ") + name;
    if (!detail.empty()) label += " (" + detail + ")";
    return {"uhd", args, label, product, serial};
}

std::vector<DeviceInfo> enumerateDevices(const std::string& only) {
    std::vector<DeviceInfo> out;
    auto want = [&](const char* driver) { return only.empty() || only == driver; };
    // Undetected drivers still get an entry, so Start explains what is wrong.
#ifdef WVT_HAVE_RTLSDR
    if (want("rtlsdr")) {
        const size_t before = out.size();
        enumerateRtlSdr(out);
        if (out.size() == before) out.push_back({"rtlsdr", "", "RTL-SDR (none detected)", "", ""});
    }
#endif
#ifdef WVT_HAVE_UHD
    if (want("uhd")) {
        const size_t before = out.size();
        enumerateUhd(out);
        if (out.size() == before) out.push_back({"uhd", "", "USRP (none detected)", "", ""});
    }
#endif
#ifdef WVT_HAVE_BB
    if (want("bb")) {
        const size_t before = out.size();
        enumerateBb(out);
        if (out.size() == before) out.push_back({"bb", "", "Signal Hound BB60 (none detected)", "", ""});
    }
#endif
#ifdef WVT_HAVE_SKIQ
    if (want("skiq")) {
        const size_t before = out.size();
        enumerateSkiq(out);
        if (out.size() == before) out.push_back({"skiq", "", "Sidekiq (none detected)", "", ""});
    }
#endif
#ifdef WVT_HAVE_STREAM_DEVICE
    if (want("zmq")) enumerateZmq(out);
#endif
    if (want("sim")) out.push_back({"sim", "", "Simulator (synthetic test signals)", "sim", ""});
    if (want("siggen")) out.push_back({"siggen", "", "Signal generator loopback", "siggen", ""});
    return out;
}

static std::unique_ptr<SdrDevice> openBackend(const StreamConfig& cfg, std::string& err) {
    if (cfg.driver == "sim") return openSimDevice(cfg, err);
    if (cfg.driver == "siggen") return openSigGenDevice(cfg, err);
#ifdef WVT_HAVE_RTLSDR
    if (cfg.driver == "rtlsdr") return openRtlSdrDevice(cfg, err);
#endif
#ifdef WVT_HAVE_UHD
    if (cfg.driver == "uhd") return openUhdDevice(cfg, err);
#endif
#ifdef WVT_HAVE_BB
    if (cfg.driver == "bb") return openBbDevice(cfg, err);
#endif
#ifdef WVT_HAVE_SKIQ
    if (cfg.driver == "skiq") return openSkiqDevice(cfg, err);
#endif
#ifdef WVT_HAVE_STREAM_DEVICE
    if (cfg.driver == "zmq") return openZmqDevice(cfg, err);
#endif
    if (cfg.driver == "rtlsdr" || cfg.driver == "uhd" || cfg.driver == "bb" || cfg.driver == "skiq" || cfg.driver == "zmq")
        err = "this wvt was built without " + cfg.driver + " support (see Live devices in docs/MANUAL.md)";
    else
        err = "unknown device driver '" + cfg.driver + "' (use sim, siggen, rtlsdr, uhd, bb, skiq or zmq)";
    return nullptr;
}

std::unique_ptr<SdrDevice> openDevice(const StreamConfig& cfg, std::string& err) {
    LOG_INFO("device", "opening %s%s%s: %s at %s, gain %s, antenna %s, bandwidth %s", cfg.driver.c_str(),
             cfg.args.empty() ? "" : ":", cfg.args.c_str(), fmtSI(cfg.rate, "S/s", 6).c_str(),
             fmtSI(cfg.fc, "Hz", 9).c_str(), cfg.agc ? "auto" : fmtSI(cfg.gain, "dB", 4).c_str(),
             cfg.antenna.empty() ? "default" : cfg.antenna.c_str(),
             cfg.bandwidth > 0 ? fmtSI(cfg.bandwidth, "Hz", 4).c_str() : "auto");
    if (cfg.driver == "uhd")
        LOG_DEBUG("device", "uhd options: channel %d, reference %s", cfg.channel, cfg.ref.empty() ? "default" : cfg.ref.c_str());
    if (cfg.driver == "bb")
        LOG_DEBUG("device", "bb options: reference level %.1f dBm, attenuator %d, amplifier %d, external reference %s",
                  cfg.gain, cfg.bbAtten, cfg.bbAmp, cfg.extRef ? "on" : "off");
    if (cfg.driver == "skiq")
        LOG_DEBUG("device", "skiq options: external reference %s", cfg.extRef ? "on" : "off");
    if (cfg.driver == "rtlsdr")
        LOG_DEBUG("device", "rtlsdr options: bias-tee %s, direct sampling %d, ppm %d", cfg.biasTee ? "on" : "off",
                  cfg.directSampling, cfg.ppm);
    std::string warn;
    if (!checkSampleRate(cfg.driver, cfg.rate, err, warn)) {
        LOG_DEBUG("device", "rejected: %s", err.c_str());
        return nullptr;
    }
    if (!warn.empty()) LOG_DEBUG("device", "rate check: %s", warn.c_str());
    auto dev = openBackend(cfg, err);
    if (!dev) {
        LOG_DEBUG("device", "open failed: %s", err.c_str());
        return nullptr;
    }
    LOG_INFO("device", "opened %s: %s at %s, %s", dev->description().c_str(), fmtSI(dev->sampleRate(), "S/s", 6).c_str(),
             fmtSI(dev->centerFreq(), "Hz", 9).c_str(), formatName(dev->format()));
    if (std::fabs(dev->sampleRate() - cfg.rate) > 1e-6 * cfg.rate)
        LOG_DEBUG("device", "sample rate %s requested, device gives %s", fmtSI(cfg.rate, "S/s", 9).c_str(),
                 fmtSI(dev->sampleRate(), "S/s", 9).c_str());
    if (std::fabs(dev->centerFreq() - cfg.fc) > 1.0)
        LOG_DEBUG("device", "center frequency %s requested, device gives %s", fmtSI(cfg.fc, "Hz", 12).c_str(),
                  fmtSI(dev->centerFreq(), "Hz", 12).c_str());
    if (!dev->notes().empty()) LOG_DEBUG("device", "notes: %s", dev->notes().c_str());
    return dev;
}

bool checkSampleRate(const std::string& driver, double rate, std::string& err, std::string& warn) {
    warn.clear();
    if (!(rate > 0)) {
        err = "sample rate must be positive";
        return false;
    }
    if (driver == "rtlsdr") {
        // RTL2832U resampler limits.
        if (!((rate > 225e3 && rate <= 300e3) || (rate > 900e3 && rate <= 3.2e6))) {
            err = "RTL-SDR sample rate must be 225-300 kS/s or 0.9-3.2 MS/s (got " + fmtSI(rate, "S/s", 4) + ")";
            return false;
        }
        if (rate > 2.4e6) warn = "RTL-SDR rates above 2.4 MS/s often drop samples";
    } else if (driver == "uhd") {
        // The fastest USRP (X410) streams 500 MS/s per channel; the model's own
        // limit is checked when it opens.
        if (rate > kUsrpMaxRate) {
            err = "USRP sample rate is limited to " + fmtSI(kUsrpMaxRate, "S/s", 4);
            return false;
        }
        if (rate > 100e6) warn = "rates above 100 MS/s need a 10 GbE (or faster) link and a fast host";
    } else if (driver == "bb") {
        const double lo = kBbBaseRate / kBbMaxDecimation;
        if (rate > kBbBaseRate * 1.001 || rate < lo * 0.999) {
            err = "BB60 sample rate must be 40 MS/s divided by a power of 2, from " + fmtSI(lo, "S/s", 4) + " to 40 MS/s";
            return false;
        }
        if (rate > 10e6) warn = "BB60 rates above 10 MS/s need a fast CPU (the API filters on the host)";
    } else if (driver == "skiq") {
        // The card's own range is checked when it opens.
        if (rate > kSkiqMaxRate) {
            err = "Sidekiq sample rate is limited to " + fmtSI(kSkiqMaxRate, "S/s", 4);
            return false;
        }
        if (rate > 61.44e6) warn = "recording above 61.44 MS/s needs a fast NVMe disk (4 bytes per sample)";
    } else if (driver == "sim" || driver == "siggen") {
        if (rate > 20e6) {
            err = std::string(driver == "sim" ? "simulator" : "loopback") + " sample rate is limited to 20 MS/s";
            return false;
        }
    }
    return true;
}

std::vector<double> supportedRates(const std::string& driver) {
    std::vector<double> r;
    if (driver == "bb")
        for (int d = 1; d <= kBbMaxDecimation; d *= 2) r.push_back(kBbBaseRate / d);
    return r;
}

double snapSampleRate(const std::string& driver, double rate) {
    const auto rates = supportedRates(driver);
    if (rates.empty() || !(rate > 0)) return rate;
    // Nearest on a log scale: the steps are factors of 2.
    double best = rates.front();
    for (double r : rates)
        if (std::fabs(std::log(r / rate)) < std::fabs(std::log(best / rate))) best = r;
    return best;
}

double bbMaxBandwidth(int decimation) {
    // From the bb_api manual, "I/Q Filtering and Bandwidth Limitations".
    static const double table[] = {27e6, 17.8e6, 8e6, 3.75e6, 2e6, 1e6, 500e3,
                                   250e3, 140e3, 65e3, 30e3, 15e3, 8e3, 4e3};
    int i = 0;
    while ((1 << (i + 1)) <= decimation && i < 13) ++i;
    return table[i];
}

int skiqGainIndex(double db, int indexMin, int indexMax, double dbPerStep) {
    if (!(dbPerStep > 0) || !std::isfinite(db)) return indexMin;
    const long i = indexMin + std::lround(db / dbPerStep);
    return (int)std::clamp<long>(i, indexMin, std::max(indexMin, indexMax));
}

double skiqGainDb(int index, int indexMin, double dbPerStep) { return (index - indexMin) * dbPerStep; }

int64_t skiqLostSamples(uint64_t expected, uint64_t got) { return (int64_t)(got - expected); }

void skiqConvert(const int16_t* in, int16_t* out, size_t values, int resolution, bool swap) {
    const int shift = std::clamp(16 - resolution, 0, 15);
    // The shift as a multiply: a left shift of a negative value is undefined before C++20.
    const int scale = 1 << shift;
    if (swap) {
        for (size_t i = 0; i + 1 < values; i += 2) {
            const int16_t q = in[i], ii = in[i + 1];
            out[i] = (int16_t)(ii * scale);
            out[i + 1] = (int16_t)(q * scale);
        }
    } else {
        for (size_t i = 0; i < values; ++i) out[i] = (int16_t)(in[i] * scale);
    }
}

int skiqTxAttenuation(double gainDb, int attenMin, int attenMax) {
    attenMax = std::max(attenMin, attenMax);
    if (!std::isfinite(gainDb)) return attenMax;  // the quiet end
    const long a = attenMax - std::lround(gainDb * 4);
    return (int)std::clamp<long>(a, attenMin, attenMax);
}

double skiqTxGainDb(int atten, int attenMax) { return (attenMax - atten) / 4.0; }

void skiqTxConvert(const std::complex<float>* in, int16_t* out, size_t n, int resolution, bool swap) {
    const int bits = std::clamp(resolution, 2, 16);
    const float full = (float)((1 << (bits - 1)) - 1);
    auto conv = [full](float v) {
        if (!(v == v)) return (int16_t)0;  // NaN
        return (int16_t)std::lround(std::clamp(v, -1.f, 1.f) * full);
    };
    for (size_t k = 0; k < n; ++k) {
        const int16_t i = conv(in[k].real()), q = conv(in[k].imag());
        out[2 * k] = swap ? q : i;
        out[2 * k + 1] = swap ? i : q;
    }
}

int skiqTxBlockSamples(double rate) {
    // A packet is the block plus a 4-word header, in steps of 256 words.
    const double want = std::isfinite(rate) && rate > 0 ? rate * 0.004 : 0;
    const long packets = std::clamp<long>(std::lround((want + 4) / 256), 1, 64);
    return (int)(packets * 256 - 4);
}

std::string skiqPortLabel(const SkiqPort& p) {
    return p.port + (p.trx ? " (TRX " : p.tx ? " (TX " : " (RX ") + p.handle + ")";
}

int skiqFindPort(const std::vector<SkiqPort>& ports, const std::string& name) {
    auto same = [](const std::string& a, const std::string& b) {
        return a.size() == b.size() && std::equal(a.begin(), a.end(), b.begin(), [](char x, char y) {
                   return std::tolower((unsigned char)x) == std::tolower((unsigned char)y);
               });
    };
    for (size_t i = 0; i < ports.size(); ++i)
        if (same(skiqPortLabel(ports[i]), name)) return (int)i;
    for (size_t i = 0; i < ports.size(); ++i)
        if (same(ports[i].port, name)) return (int)i;
    return -1;
}

std::vector<std::string> txDrivers() {
    std::vector<std::string> d;
#ifdef WVT_HAVE_UHD
    d.push_back("uhd");
#endif
#ifdef WVT_HAVE_SKIQ
    d.push_back("skiq");
#endif
    return d;
}

std::unique_ptr<SdrTx> openTx(const TxConfig& cfg, std::string& err) {
    LOG_INFO("tx", "opening transmitter %s:%s at %s, %s", cfg.driver.c_str(), cfg.args.c_str(),
             fmtSI(cfg.rate, "S/s", 6).c_str(), fmtSI(cfg.fc, "Hz", 9).c_str());
    if (!(cfg.rate > 0)) {
        err = "transmit sample rate must be positive";
        return nullptr;
    }
#ifdef WVT_HAVE_UHD
    if (cfg.driver == "uhd") {
        if (cfg.rate > kUsrpMaxRate) {
            err = "USRP sample rate is limited to " + fmtSI(kUsrpMaxRate, "S/s", 4);
            return nullptr;
        }
        return openUhdTx(cfg, err);
    }
#endif
#ifdef WVT_HAVE_SKIQ
    if (cfg.driver == "skiq") {
        if (cfg.rate > kSkiqMaxRate) {
            err = "Sidekiq sample rate is limited to " + fmtSI(kSkiqMaxRate, "S/s", 4);
            return nullptr;
        }
        return openSkiqTx(cfg, err);
    }
#endif
    if (cfg.driver == "uhd")
        err = "this wvt was built without UHD support, so it can't transmit with a USRP (see the manual: Live devices)";
    else if (cfg.driver == "skiq")
        err = "this wvt was built without the Sidekiq SDK, so it can't transmit with a Sidekiq (see the manual: Live devices)";
    else
        err = "no transmitter driver '" + cfg.driver + "' (use uhd or skiq)";
    return nullptr;
}
