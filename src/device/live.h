#pragma once
// Live device streaming: owns the open SdrDevice, the SampleRing it fills,
// the Recorder, the network stream publisher (issue #96), and a spectrum
// thread that turns the newest samples into waterfall rows for the UI.
#include <atomic>
#include <condition_variable>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "dsp/density.h"
#include "dsp/dsp.h"
#include "io/recorder.h"
#include "common/sample_ring.h"
#include "device/sdr_device.h"
#include "net/zmq_pub.h"

struct LiveParams {
    int nfft = 2048;
    int window = (int)WindowType::BlackmanHarris;
    int avg = 0;             // FFTs averaged per row; 0 = all new samples (up to kMaxAnalyzeRate)
    int maxCols = 2048;      // bins beyond this are max-pooled
    double rowsPerSec = 30;  // target row rate
    bool density = false;    // collect the persistence spectrum (issue #148) from each FFT
    double densityDecayS = 2;     // old FFTs fade with this time constant; 0 = they stay
    double densityStepDb = 0.5;
    bool operator==(const LiveParams&) const = default;
};

// Rows produced since the UI last asked. `gen` changes whenever the row
// geometry or meaning changes (FFT size, columns, frequency, rate); the UI
// then discards its history.
struct LiveRows {
    uint64_t gen = 0;
    int cols = 0;
    double f0 = 0, f1 = 0;  // absolute frequency extent of the columns
    int n = 0;              // rows in db
    std::vector<float> db;  // n * cols, oldest first
    std::vector<float> lin; // n * cols, linear power (for spectrum averaging)
    struct Span {
        int64_t s0 = 0, s1 = 0;  // the stream positions that the row stands for
        int ffts = 1;            // the FFTs averaged in it
    };
    std::vector<Span> span;  // n
};

class LiveEngine {
public:
    struct Stats {
        bool running = false;
        std::string description, notes, error;
        double fc = 0, rate = 0;
        SampleFormat fmt = SampleFormat::CI16;
        double analyzed = 1;   // fraction of samples that went into FFTs
        bool gpu = false;      // the last row was computed on the GPU
        double rowPeriod = 0;  // measured seconds between rows
        int64_t received = 0;  // samples received from the device
        int64_t dropped = 0;   // known lost samples (device overflows)
        int64_t gapEvents = 0; // overflow events (count may be unknown)
    };

    explicit LiveEngine(std::function<void()> wake);
    ~LiveEngine();

    // Opens the device, starts streaming and the spectrum thread. If the
    // engine published before (a restart for a new rate or option), it
    // publishes again, with a new stream ID.
    bool start(const StreamConfig& cfg, std::string& err);
    void stop();
    bool running() const { return dev_ != nullptr; }
    const StreamConfig& config() const { return cfg_; }
    GainRange gainRange() const;
    DeviceCaps caps() const;  // of the open device

    bool setCenterFreq(double hz, std::string& err);
    bool setGain(bool agc, double db, std::string& err);
    uint64_t gainChanges() const { return gainChanges_; }  // by setGain; on the thread that calls it
    void setParams(const LiveParams& p);

    void takeRows(LiveRows& out);
    // The persistence spectrum, when it changed since the last call. It counts each
    // FFT of the new samples, up to kMaxAnalyzeRate, whatever the rows average.
    bool takeDensity(DensityImage& out);
    void resetDensity() { densityReset_ = true; }
    // For extra readers (audio): the ring, its format, and the first sample of
    // the current tuning.
    std::shared_ptr<SampleRing> ring() const { return ring_; }
    SampleFormat format() const { return dev_ ? dev_->format() : SampleFormat::CI16; }
    double sampleRate() const { return dev_ ? dev_->sampleRate() : 0; }
    int64_t freshFrom() const { return freshFrom_.load(); }
    Stats stats() const;

    // startAt: the stream position to start from, when the ring still has it
    // (a recording that starts before its trigger); -1 = now.
    bool startRecording(const RecordConfig& cfg, std::string& err, int64_t startAt = -1);
    void stopRecording() { rec_.stop(); }
    Recorder& recorder() { return rec_; }

    // Publishes the stream over ZMQ on UDP (issue #96), next to a recording.
    bool startPublishing(const PublishConfig& cfg, std::string& err);
    void stopPublishing() { pub_.stop(); }
    const StreamPublisher& publisher() const { return pub_; }

private:
    void spectrumLoop();

    std::function<void()> wake_;
    StreamConfig cfg_;
    std::unique_ptr<SdrDevice> dev_;
    std::shared_ptr<SampleRing> ring_;
    Recorder rec_;
    StreamPublisher pub_;

    std::thread th_;
    std::atomic<bool> quit_{false};
    mutable std::mutex m_;  // guards params_, gen_, pending_, stats below
    std::condition_variable cv_;
    LiveParams params_;
    uint64_t gen_ = 1;
    uint64_t gainChanges_ = 0;  // the caller's thread only
    LiveRows pending_;
    DensityImage density_;       // guarded by m_
    bool densityNew_ = false;    // guarded by m_: the UI did not take density_ yet
    std::atomic<bool> densityReset_{false};
    double analyzed_ = 1, rowPeriod_ = 0;
    std::atomic<bool> onGpu_{false};
    std::atomic<int64_t> freshFrom_{0};  // rows use only samples from here on (set on retune)
};
