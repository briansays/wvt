#pragma once
// Signal detection on a live stream (issue #121): the rows of the live
// waterfall go through the stages of detect.h (noise floor, linking), and the
// signals keep their start when they are on for longer than the rows that the
// detector holds. SignalTrigger decides from them when to record.
//
// No UI and no threads: the owner adds the rows and calls update().
#include <cstdint>
#include <string>
#include <vector>

struct LiveDetectParams {
    double thresholdDb = 10;  // over the noise floor, in one column
    double minBwHz = 0, minDurS = 0;
    double gapS = 0;  // a signal goes on across a gap up to this; 0 = 2 rows
    bool operator==(const LiveDetectParams&) const = default;
};

struct LiveSignal {
    int64_t r0 = 0, r1 = 0;  // rows [r0, r1), counted from the detector's first row
    int64_t s0 = 0, s1 = 0;  // stream positions (samples) of the start and the end
    double fLo = 0, fHi = 0, fCenter = 0;  // absolute Hz
    double peakDb = -200, snrDb = 0;       // the largest cell (dBFS), the mean over the noise floor
    bool active = false;                   // on in the newest rows
    bool startKnown = true;  // false: it was on when the detector started (or its start was not seen)
    double bw() const { return fHi - fLo; }
};

class LiveDetector {
public:
    static constexpr int kMinRows = 8;  // rows before the first detection
    void reset();
    // One row: the mean power of each column (linear), its band, the stream
    // positions [s0, s1) and the number of FFTs averaged in it. A new band or
    // number of columns starts again.
    void add(const float* lin, int cols, double f0, double f1, int64_t s0, int64_t s1, int ffts);
    // Finds the signals in [bandLo, bandHi] (absolute Hz). `rate`: samples per
    // second. Signals that ended more than keepRows rows ago are dropped.
    void update(const LiveDetectParams& p, double rate, double bandLo, double bandHi, int64_t keepRows);
    const std::vector<LiveSignal>& signals() const { return shown_; }  // in start order
    int64_t rows() const { return total_; }
    int64_t position() const { return total_ > 0 ? info(total_ - 1).s1 : 0; }  // the end of the newest row
    double noiseDb() const { return noiseDb_; }  // dBFS in one column
    bool tooMany() const { return tooMany_; }    // the threshold is in the noise: the list is old

private:
    struct Row {
        int64_t s0 = 0, s1 = 0;
        int ffts = 1;
    };
    const Row& info(int64_t row) const { return info_[(size_t)(row % cap_)]; }

    int cols_ = 0;
    double f0_ = 0, f1_ = 0;
    int64_t cap_ = 1, total_ = 0;  // rows held, rows added
    std::vector<float> hist_;      // cap_ x cols_, row r at r % cap_
    std::vector<Row> info_;
    std::vector<LiveSignal> all_;    // also the ones that are too short to show yet
    std::vector<LiveSignal> shown_;
    double noiseDb_ = -200;
    bool tooMany_ = false;
};

struct SignalTriggerParams {
    double beforeS = 0.25;  // record from this long before the signal ...
    double afterS = 1;      // ... to this long after the last one
    bool operator==(const SignalTriggerParams&) const = default;
};

// When to record: a signal that starts after arm() starts a recording, and
// the recording ends afterS after the last signal that started since then. Signals
// that were on before do not count. Then it waits for the next signal.
class SignalTrigger {
public:
    enum class Act { None, Start, Stop };
    void arm(int64_t now);  // a stream position
    void disarm() { armed_ = recording_ = false; }
    bool armed() const { return armed_; }
    bool recording() const { return recording_; }  // its own recording
    // `now`: the end of the newest row. recActive: a recording runs, its own or
    // another one (then it waits).
    Act poll(const std::vector<LiveSignal>& sig, int64_t now, double rate, const SignalTriggerParams& p, bool recActive);
    int64_t startAt() const { return startAt_; }          // after Start: where the recording starts
    const LiveSignal& signal() const { return signal_; }  // after Start: the signal

private:
    bool armed_ = false, recording_ = false;
    int64_t armAt_ = 0, lastOn_ = 0, startAt_ = 0;
    LiveSignal signal_;
};

// "threshold=12,min-bw=5k,min-duration=20m,gap=0.1,before=0.5,after=2,count=3"
// (--signal-opt). False with err on a bad key or value.
bool liveSignalOptions(const std::string& list, LiveDetectParams& d, SignalTriggerParams& t, int& count, std::string& err);
