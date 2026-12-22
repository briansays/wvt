// A simulated RTL-SDR behind the librtlsdr calls that wvt uses, so the backend can be built
// and tested without the library or a device, as tools/bb_sim does for the BB60. It streams in
// real time and makes a tone at 100.2 MHz (it moves with the tuning, and its level follows
// the gain) and noise.
// Environment, for tests:
//   WVT_RTLSDR_SIM=A,B,...      the serial numbers of the devices ("none": no device, "-": a
//                               device without one; default 00000001)
//   WVT_RTLSDR_SIM_FAIL=NAME    the function rtlsdr_NAME fails with -1
//   WVT_RTLSDR_SIM_UNPLUG=S     the device goes away S seconds after streaming starts
//   WVT_RTLSDR_SIM_LOG=FILE     adds a line for each call that changes the device
#include <rtl-sdr.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "sim_env.h"

struct rtlsdr_dev {
    uint32_t index = 0;
    std::atomic<uint32_t> fc{0}, rate{0};
    std::atomic<int> gain{0};
    std::atomic<bool> manual{false}, reading{false}, cancel{false};
    int ppm = 0;
};

namespace {
constexpr double kToneHz = 100.2e6;
// The steps of an R820T, in tenths of a dB.
constexpr int kGains[] = {0,   9,   14,  27,  37,  77,  87,  125, 144, 157, 166, 197, 207, 229, 254,
                          280, 297, 328, 338, 364, 372, 386, 402, 421, 434, 439, 445, 480, 496};
constexpr double kPi = 3.14159265358979323846;

std::vector<std::string> serials() {
    const std::string s = simEnv("WVT_RTLSDR_SIM");
    if (s == "none") return {};
    if (s.empty()) return {"00000001"};
    std::vector<std::string> v;
    for (size_t i = 0; i <= s.size();) {
        const size_t j = std::min(s.find(',', i), s.size());
        v.push_back(s.substr(i, j - i) == "-" ? "" : s.substr(i, j - i));
        i = j + 1;
    }
    return v;
}

// The result of a call: `r`, or -1 when the test wants it to fail.
int call(const char* name, const std::string& args, int r = 0) {
    if (simFails("WVT_RTLSDR_SIM", name)) r = -1;
    simLog("WVT_RTLSDR_SIM", name, args, r);
    return r;
}

std::mutex openM;
std::vector<uint32_t> openDevices;
}  // namespace

extern "C" {

uint32_t rtlsdr_get_device_count(void) { return (uint32_t)serials().size(); }

const char* rtlsdr_get_device_name(uint32_t index) { return index < serials().size() ? "Generic RTL2832U OEM" : ""; }

int rtlsdr_get_device_usb_strings(uint32_t index, char* manufact, char* product, char* serial) {
    const auto all = serials();
    if (index >= all.size()) return -2;
    // A device without a serial number has no strings at all.
    const bool strings = !all[index].empty();
    if (manufact) strcpy(manufact, strings ? "RTLSDRBlog" : "");
    if (product) strcpy(product, strings ? "Blog V3 (simulated)" : "");
    if (serial) snprintf(serial, 256, "%s", all[index].c_str());
    return 0;
}

int rtlsdr_get_index_by_serial(const char* serial) {
    if (!serial) return -1;
    const auto all = serials();
    if (all.empty()) return -2;
    for (size_t i = 0; i < all.size(); ++i)
        if (all[i] == serial) return (int)i;
    return -3;
}

int rtlsdr_open(rtlsdr_dev_t** dev, uint32_t index) {
    std::lock_guard<std::mutex> lk(openM);
    int r = index < serials().size() ? 0 : -1;
    for (uint32_t i : openDevices)
        if (i == index) r = -6;  // LIBUSB_ERROR_BUSY
    r = call("open", std::to_string(index), r);
    if (r != 0) return r;
    openDevices.push_back(index);
    *dev = new rtlsdr_dev;
    (*dev)->index = index;
    return 0;
}

int rtlsdr_close(rtlsdr_dev_t* dev) {
    if (!dev) return -1;
    if (dev->reading) {
        fprintf(stderr, "rtlsdr_sim: closed while it streams\n");
        abort();
    }
    std::lock_guard<std::mutex> lk(openM);
    for (size_t i = 0; i < openDevices.size(); ++i)
        if (openDevices[i] == dev->index) openDevices.erase(openDevices.begin() + (long)i--);
    delete dev;
    return call("close", "");
}

int rtlsdr_set_center_freq(rtlsdr_dev_t* dev, uint32_t freq) {
    const int r = call("set_center_freq", std::to_string(freq), freq > 1766000000u ? -1 : 0);
    if (r == 0) dev->fc = freq;
    return r;
}
uint32_t rtlsdr_get_center_freq(rtlsdr_dev_t* dev) { return dev->fc; }

int rtlsdr_set_freq_correction(rtlsdr_dev_t* dev, int ppm) {
    const int r = call("set_freq_correction", std::to_string(ppm), dev->ppm == ppm ? -2 : 0);
    if (r == 0) dev->ppm = ppm;
    return r;
}

enum rtlsdr_tuner rtlsdr_get_tuner_type(rtlsdr_dev_t*) { return RTLSDR_TUNER_R820T; }

int rtlsdr_get_tuner_gains(rtlsdr_dev_t*, int* gains) {
    const int n = call("get_tuner_gains", gains ? "list" : "count", (int)(sizeof kGains / sizeof *kGains));
    if (n > 0 && gains) memcpy(gains, kGains, sizeof kGains);
    return n;
}
int rtlsdr_set_tuner_gain(rtlsdr_dev_t* dev, int gain) {
    const int r = call("set_tuner_gain", std::to_string(gain));
    if (r == 0) dev->gain = gain;
    return r;
}
int rtlsdr_set_tuner_gain_mode(rtlsdr_dev_t* dev, int manual) {
    const int r = call("set_tuner_gain_mode", std::to_string(manual));
    if (r == 0) dev->manual = manual != 0;
    return r;
}

int rtlsdr_set_sample_rate(rtlsdr_dev_t* dev, uint32_t rate) {
    const bool ok = (rate > 225000 && rate <= 300000) || (rate > 900000 && rate <= 3200000);
    const int r = call("set_sample_rate", std::to_string(rate), ok ? 0 : -22);
    // The steps of the resampler, as in librtlsdr.
    const double clock = 28.8e6 * (1 << 22);
    if (r == 0) {
        const uint32_t ratio = (uint32_t)(clock / rate) & 0x0ffffffc;
        dev->rate = (uint32_t)(clock / (ratio | ((ratio & 0x08000000) << 1)));
    }
    return r;
}
uint32_t rtlsdr_get_sample_rate(rtlsdr_dev_t* dev) { return dev->rate; }

int rtlsdr_set_direct_sampling(rtlsdr_dev_t*, int on) { return call("set_direct_sampling", std::to_string(on)); }
int rtlsdr_set_bias_tee(rtlsdr_dev_t*, int on) { return call("set_bias_tee", std::to_string(on)); }
int rtlsdr_reset_buffer(rtlsdr_dev_t*) { return call("reset_buffer", ""); }

int rtlsdr_read_async(rtlsdr_dev_t* dev, rtlsdr_read_async_cb_t cb, void* ctx, uint32_t buf_num, uint32_t buf_len) {
    using Clock = std::chrono::steady_clock;
    int r = call("read_async", std::to_string(buf_num) + ", " + std::to_string(buf_len),
                 buf_len == 0 || buf_len % 512 ? -1 : 0);
    if (r != 0) return r;
    dev->cancel = false;
    dev->reading = true;
    const std::string unplug = simEnv("WVT_RTLSDR_SIM_UNPLUG");
    const double end = unplug.empty() ? 1e9 : atof(unplug.c_str());
    std::vector<unsigned char> buf(buf_len);
    const auto t0 = Clock::now();
    const double rate = dev->rate;
    double phase = 0;
    uint32_t noise = 0x12345678;
    for (int64_t samples = buf_len / 2; !dev->cancel; samples += buf_len / 2) {
        if ((double)samples / rate > end) {
            r = -5;  // LIBUSB_ERROR_NOT_FOUND
            break;
        }
        std::this_thread::sleep_until(t0 + std::chrono::duration_cast<Clock::duration>(std::chrono::duration<double>(samples / rate)));
        const double off = kToneHz - dev->fc;
        const double step = std::fabs(off) < rate / 2 ? 2 * kPi * off / rate : 0;
        const double db = dev->manual ? dev->gain / 10.0 : 30;
        const double a = step == 0 ? 0 : std::fmin(120, 100 * std::pow(10, (db - 40) / 20));
        for (uint32_t i = 0; i + 1 < buf_len; i += 2) {
            noise = noise * 1664525u + 1013904223u;
            buf[i] = (unsigned char)std::lround(127.5 + a * std::cos(phase) + ((noise >> 24) & 1) - 0.5);
            buf[i + 1] = (unsigned char)std::lround(127.5 + a * std::sin(phase) + ((noise >> 25) & 1) - 0.5);
            phase = std::fmod(phase + step, 2 * kPi);
        }
        cb(buf.data(), buf_len, ctx);
    }
    dev->reading = false;
    return r;
}

// As in librtlsdr, this does nothing before the reading has started.
int rtlsdr_cancel_async(rtlsdr_dev_t* dev) {
    if (!dev->reading) return -2;
    dev->cancel = true;
    return 0;
}
}
