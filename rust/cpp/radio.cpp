#include "radio.h"

#include <utility>

#include "wvt_rust.h"

extern "C" {
struct WvtSink {
    void* context;
    void (*data)(void* context, const uint8_t* samples, size_t bytes);
    void (*gap)(void* context, int64_t lost, const uint8_t* why, size_t len);  // lost < 0: unknown
    void (*retune)(void* context, double fc);
};
// These give null or false with a text in `why`.
void* wvt_rust_radio_open(const uint8_t* config, size_t len, WvtBuf* why);
bool wvt_rust_radio_start(const void* d, WvtSink sink, WvtBuf* why);
bool wvt_rust_radio_tune(const void* d, double hz, WvtBuf* why);
bool wvt_rust_radio_gain(const void* d, bool agc, double db, WvtBuf* why);
void wvt_rust_radio_stop(const void* d);
void wvt_rust_radio_close(void* d);
double wvt_rust_radio_fc(const void* d);
double wvt_rust_radio_rate(const void* d);
int32_t wvt_rust_radio_format(const void* d);
bool wvt_rust_radio_marks_retunes(const void* d);
WvtBuf wvt_rust_radio_texts(const void* d);  // the description, the notes, the fatal error
WvtBuf wvt_rust_radio_gains(const void* d);
WvtBuf wvt_rust_radio_caps(const void* d);
WvtBuf wvt_rust_radio_list(const uint8_t* driver, size_t len);

// The transmitters
void* wvt_rust_tx_open(const uint8_t* config, size_t len, WvtBuf* why);
bool wvt_rust_tx_start(const void* t, void* context, void (*fill)(void* context, float* samples, size_t count), WvtBuf* why);
bool wvt_rust_tx_tune(const void* t, double hz, WvtBuf* why);
bool wvt_rust_tx_gain(const void* t, double db, WvtBuf* why);
void wvt_rust_tx_stop(const void* t);
void wvt_rust_tx_close(void* t);
WvtBuf wvt_rust_tx_state(const void* t);
}

namespace wire {
template <class A>
void fields(A& a, StreamConfig& c) {
    a.all(c.driver, c.args, c.fc, c.rate, c.agc, c.gain, c.antenna, c.bandwidth, c.channel, c.ref, c.biasTee, c.directSampling,
          c.ppm, c.bbAtten, c.bbAmp, c.extRef);
}
template <class A>
void fields(A& a, DeviceInfo& d) { a.all(d.driver, d.args, d.label, d.product, d.serial); }
template <class A>
void fields(A& a, Range& r) { a.all(r.min, r.max); }
template <class A>
void fields(A& a, DeviceCaps& c) { a.all(c.product, c.usb, c.channels, c.antennas, c.refs, c.freq, c.rate, c.bandwidth); }
template <class A>
void fields(A& a, TxConfig& c) {
    a.all(c.driver, c.args, c.antenna, c.fc, c.rate, c.gain, c.bandwidth, c.channel, c.ref);
}
}  // namespace wire

namespace {
template <class F>
bool done(F f, std::string& err) {
    WvtBuf why;
    if (f(&why)) return true;
    err = rust::take(why);
    return false;
}

class Radio : public SdrDevice {
public:
    explicit Radio(void* d) : d_(d) {}
    ~Radio() override { wvt_rust_radio_close(d_); }
    Radio(const Radio&) = delete;
    Radio& operator=(const Radio&) = delete;

    bool start(DataFn data, GapFn gap, std::string& err) override {
        wvt_rust_radio_stop(d_);  // before the functions change
        data_ = std::move(data);
        gap_ = std::move(gap);
        const size_t bytes = formatBytesPerSample(format());
        sampleBytes_ = (int64_t)bytes;
        const WvtSink sink{this,
                           [](void* c, const uint8_t* p, size_t n) {
                               auto* r = (Radio*)c;
                               r->data_(p, (int64_t)n / r->sampleBytes_);
                           },
                           [](void* c, int64_t lost, const uint8_t* why, size_t n) {
                               ((Radio*)c)->gap_(lost, std::string((const char*)why, n).c_str());
                           },
                           [](void* c, double fc) {
                               auto* r = (Radio*)c;
                               if (r->retune_) r->retune_(fc);
                           }};
        return done([&](WvtBuf* why) { return wvt_rust_radio_start(d_, sink, why); }, err);
    }
    void stop() override { wvt_rust_radio_stop(d_); }
    bool setCenterFreq(double hz, std::string& err) override {
        return done([&](WvtBuf* why) { return wvt_rust_radio_tune(d_, hz, why); }, err);
    }
    bool setGain(bool agc, double db, std::string& err) override {
        return done([&](WvtBuf* why) { return wvt_rust_radio_gain(d_, agc, db, why); }, err);
    }
    double centerFreq() const override { return wvt_rust_radio_fc(d_); }
    double sampleRate() const override { return wvt_rust_radio_rate(d_); }
    SampleFormat format() const override { return (SampleFormat)wvt_rust_radio_format(d_); }
    GainRange gainRange() const override {
        const std::string b = rust::take(wvt_rust_radio_gains(d_));
        GainRange g;
        bool level = false;
        wire::Dec(b).all(g.min, g.max, g.step, g.steps, g.agc, level);
        if (level) g.label = "Ref level", g.unit = "dBm";
        return g;
    }
    DeviceCaps caps() const override {
        const std::string b = rust::take(wvt_rust_radio_caps(d_));
        DeviceCaps c;
        wire::Dec(b).all(c);
        return c;
    }
    std::string description() const override { return texts().description; }
    std::string notes() const override { return texts().notes; }
    std::string fatalError() const override { return texts().fatal; }
    void setRetuneMark(RetuneFn f) override { retune_ = std::move(f); }
    bool usesRetuneMark() const override { return wvt_rust_radio_marks_retunes(d_); }

private:
    struct Texts {
        std::string description, notes, fatal;
    };
    Texts texts() const {
        const std::string b = rust::take(wvt_rust_radio_texts(d_));
        Texts t;
        wire::Dec(b).all(t.description, t.notes, t.fatal);
        return t;
    }

    void* d_;
    DataFn data_;
    GapFn gap_;
    RetuneFn retune_;
    int64_t sampleBytes_ = 1;
};

class Transmitter : public SdrTx {
public:
    explicit Transmitter(void* t) : t_(t) {}
    ~Transmitter() override { wvt_rust_tx_close(t_); }
    Transmitter(const Transmitter&) = delete;
    Transmitter& operator=(const Transmitter&) = delete;

    bool start(FillFn fill, std::string& err) override {
        wvt_rust_tx_stop(t_);  // before the function changes
        fill_ = std::move(fill);
        const auto call = [](void* c, float* samples, size_t n) {
            ((Transmitter*)c)->fill_(reinterpret_cast<std::complex<float>*>(samples), (int64_t)n);
        };
        return done([&](WvtBuf* why) { return wvt_rust_tx_start(t_, this, call, why); }, err);
    }
    void stop() override { wvt_rust_tx_stop(t_); }
    bool setCenterFreq(double hz, std::string& err) override {
        return done([&](WvtBuf* why) { return wvt_rust_tx_tune(t_, hz, why); }, err);
    }
    bool setGain(double db, std::string& err) override {
        return done([&](WvtBuf* why) { return wvt_rust_tx_gain(t_, db, why); }, err);
    }
    double centerFreq() const override { return state().fc; }
    double sampleRate() const override { return state().rate; }
    double gain() const override { return state().gain; }
    GainRange gainRange() const override { return state().range; }
    std::string description() const override { return state().description; }
    std::string antenna() const override { return state().antenna; }
    std::string notes() const override { return state().notes; }
    std::string fatalError() const override { return state().fatal; }
    Stats stats() const override { return state().stats; }

private:
    struct State {
        double fc = 0, rate = 0, gain = 0;
        GainRange range;
        std::string description, antenna, notes, fatal;
        Stats stats;
    };
    State state() const {
        const std::string b = rust::take(wvt_rust_tx_state(t_));
        State s;
        wire::Dec(b).all(s.fc, s.rate, s.gain, s.range.min, s.range.max, s.range.step, s.range.steps, s.range.agc, s.description,
                         s.antenna, s.notes, s.fatal, s.stats.sent, s.stats.underflows, s.stats.seqErrors, s.stats.timeErrors);
        return s;
    }

    void* t_;
    FillFn fill_;
};
}  // namespace

namespace rust {
std::unique_ptr<SdrDevice> openRadio(const StreamConfig& cfg, std::string& err) {
    init();
    wire::Enc e;
    e.all(cfg);
    WvtBuf why;
    void* d = wvt_rust_radio_open((const uint8_t*)e.b.data(), e.b.size(), &why);
    if (d) return std::make_unique<Radio>(d);
    err = take(why);
    return nullptr;
}

void listRadios(const std::string& driver, std::vector<DeviceInfo>& out) {
    init();
    const std::string b = take(wvt_rust_radio_list((const uint8_t*)driver.data(), driver.size()));
    std::vector<DeviceInfo> v;
    wire::Dec(b).all(v);
    out.insert(out.end(), v.begin(), v.end());
}

std::unique_ptr<SdrTx> openTransmitter(const TxConfig& cfg, std::string& err) {
    init();
    wire::Enc e;
    e.all(cfg);
    WvtBuf why;
    void* t = wvt_rust_tx_open((const uint8_t*)e.b.data(), e.b.size(), &why);
    if (t) return std::make_unique<Transmitter>(t);
    err = take(why);
    return nullptr;
}
}  // namespace rust
