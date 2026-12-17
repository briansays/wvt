#pragma once
// Signals on a live stream (issue #121): feeds the rows of a LiveEngine to a
// LiveDetector, and starts and stops recordings with a SignalTrigger. The
// window (app_live.cpp) and --no-gui (main.cpp) both use it, on one thread.
#include <cstdint>
#include <string>

#include "device/live.h"
#include "dsp/live_detect.h"

class LiveSignals {
public:
    enum class Event { None, Started, Stopped, Done, Failed };

    LiveDetectParams detect;
    SignalTriggerParams trigger;
    int maxRecordings = 0;  // stop waiting after this many; 0 = no limit

    void reset();  // forgets the rows and the signals; stays armed
    // The rows from LiveEngine::takeRows, at `rate` samples per second.
    void addRows(const LiveRows& r, const LiveEngine& live, double rate);
    // Finds the signals in the band again when 0.2 s or more of new rows came. True when it did.
    bool update(double bandLo, double bandHi, int64_t keepRows);
    const LiveDetector& detector() const { return det_; }

    void arm();
    bool armed() const { return trig_.armed(); }
    bool recording() const { return trig_.recording(); }
    int recordings() const { return recordings_; }
    // Stops waiting, and ends the recording that a signal started.
    void disarm(LiveEngine* live);
    // After update() was true: starts or stops a recording. cfg.prefix gets
    // "_sigNNNN", so that two recordings in one second have their own names.
    // msg: what it did, or why it failed (then it is disarmed).
    Event poll(LiveEngine& live, const RecordConfig& cfg, std::string& msg);

private:
    LiveDetector det_;
    SignalTrigger trig_;
    double rate_ = 0;
    int64_t pos_ = 0, updatedAt_ = 0, skipTo_ = 0;  // stream positions
    uint64_t gen_ = 0, gain_ = 0;
    int recordings_ = 0, fileNo_ = 0;
};
