#pragma once
// The identification of all the signals in a part of a file, for the labels on
// the File view's waterfall: the signal detection (AnaKind::Detect), the
// detections of one transmitter put together, and the identification
// (AnaKind::Identify) of each of those.
#include <cstdint>
#include <memory>
#include <string>
#include <vector>

#include "dsp/analysis.h"

struct IdentScanReq {
    Source src;
    int64_t s0 = 0, s1 = 0;          // the samples to search
    int64_t lo = 0, hi = 0;          // the samples that may be read (the segment): the margins around a signal
    double bandLo = 0, bandHi = 0;   // only signals with their center in this band (absolute Hz); equal: all
    DetectParams detect;
    int maxSignals = 50;             // the most signals in the result
    bool operator==(const IdentScanReq&) const = default;
};

// One signal that was strong and long enough to look at: the times that it is on, and what it is.
struct IdentScanSignal {
    std::vector<Detection> on;  // in time order
    AnaRegion reg;              // what the identification read: the same region on the Identify tab gives the same answer
    bool crowded = false;       // another signal is in its band for a part of its time: the guess is not sure
    IdentRes ident;
    double t0() const { return on.front().t0; }
    double t1() const { return on.back().t1; }
    const Detection& strongest() const;
};

struct IdentScanRes {
    IdentScanReq req;
    std::string err;
    std::vector<IdentScanSignal> sig;  // the strongest first
    bool more = false;                 // there were more than maxSignals, or more detections than DetectParams::maxSignals
    int skipped = 0;                   // too weak or too short for the identification, or a side lobe of a burst
    double seconds = 0;
    int identified() const;  // those with a form
};

// Detections (in time order) that are one signal that goes on and off: the
// same band (center and width), about the same power, and never on at the same time.
std::vector<std::vector<Detection>> identGroup(const std::vector<Detection>& sig, double rbwHz);

// Null when cancelled.
std::shared_ptr<IdentScanRes> identifyScan(const IdentScanReq& r, const CancelFn& cancelled, Progress* progress = nullptr);

// A few words for the label: "QPSK, 100 kBd", with "?" when the confidence is
// low. A known signal of high confidence comes first: "AIS (ships): 2-FSK, 9.6 kBd".
std::string identLabel(const IdentScanSignal& s);
