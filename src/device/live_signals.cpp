#include "device/live_signals.h"

#include <cmath>
#include <cstdio>

#include "common/log.h"
#include "common/ui_util.h"

void LiveSignals::reset() {
    det_.reset();
    updatedAt_ = pos_;
}

void LiveSignals::arm() {
    trig_.arm(pos_);
    recordings_ = 0;
}

void LiveSignals::disarm(LiveEngine* live) {
    if (trig_.recording() && live) live->stopRecording();
    trig_.disarm();
}

void LiveSignals::addRows(const LiveRows& r, const LiveEngine& live, double rate) {
    if (r.n <= 0 || r.cols <= 0) return;
    if (r.span.front().s1 < pos_) {
        // Another stream (the device started again): the positions start from 0.
        pos_ = skipTo_ = 0;
        det_.reset();
        if (trig_.armed()) trig_.arm(0);
        updatedAt_ = 0;
    }
    if (r.gen != gen_ || rate != rate_) reset();
    gen_ = r.gen;
    rate_ = rate;
    if (const uint64_t g = live.gainChanges(); g != gain_) {
        // The level of the noise steps, which is not a signal. The rows until
        // the new gain is in the samples do not count.
        gain_ = g;
        reset();
        skipTo_ = r.span.back().s1 + (int64_t)(0.3 * rate);
    }
    for (int i = 0; i < r.n; ++i) {
        const LiveRows::Span& s = r.span[(size_t)i];
        pos_ = s.s1;
        if (s.s0 >= skipTo_) det_.add(&r.lin[(size_t)i * (size_t)r.cols], r.cols, r.f0, r.f1, s.s0, s.s1, s.ffts);
    }
}

bool LiveSignals::update(double bandLo, double bandHi, int64_t keepRows) {
    if ((double)(pos_ - updatedAt_) < 0.2 * rate_ || det_.rows() == 0) return false;
    updatedAt_ = pos_;
    det_.update(detect, rate_, bandLo, bandHi, keepRows);
    return true;
}

LiveSignals::Event LiveSignals::poll(LiveEngine& live, const RecordConfig& cfg, std::string& msg) {
    const bool was = trig_.recording();
    const SignalTrigger::Act act = trig_.poll(det_.signals(), pos_, rate_, trigger, live.recorder().active());
    if (act == SignalTrigger::Act::Start) {
        RecordConfig c = cfg;
        char tag[16];
        snprintf(tag, sizeof tag, "_sig%04d", ++fileNo_);
        c.prefix = (cfg.prefix.empty() ? "wvt" : cfg.prefix) + tag;
        std::string err;
        if (!live.startRecording(c, err, trig_.startAt())) {
            trig_.disarm();
            msg = err;
            return Event::Failed;
        }
        const LiveSignal& s = trig_.signal();
        msg = "signal at " + fmtSI(s.fCenter, "Hz", 9) + ", " + fmtSI(s.bw(), "Hz", 4) + " wide, SNR " + fmtSI(s.snrDb, "dB", 3);
        return Event::Started;
    }
    if (act == SignalTrigger::Act::Stop) live.stopRecording();
    if (!was || trig_.recording()) return Event::None;
    // The recording ended: after the signal, at its limit, by the user or with an error.
    const Recorder::Status st = live.recorder().status();
    if (st.failed) {
        trig_.disarm();
        msg = st.stopReason;
        return Event::Failed;
    }
    msg = st.dataPath + " (" + fmtSI(st.seconds, "s", 4) + ")";
    ++recordings_;
    if (maxRecordings > 0 && recordings_ >= maxRecordings) {
        trig_.disarm();
        return Event::Done;
    }
    return Event::Stopped;
}
