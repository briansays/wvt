#pragma once
// The message format of the waveform parameters (see wire.h).
#include "siggen/siggen.h"
#include "wire.h"

namespace wire {
template <class A>
void fields(A& a, ChainItem& c) {
    a.all(c.path, c.fp, c.fileRate, c.start, c.len, c.offset, c.keepLevel, c.ampDb, c.repeats, c.gapAfter);
}
template <class A>
void fields(A& a, WaveformParams& p) {
    a.all(p.mode, p.rate, p.fc, p.offset, p.ampDb, p.phaseDeg, p.driftHzPerSec, p.fSweep, p.fFrom, p.fTo, p.sweepPeriod, p.fStep,
          p.fDwell, p.aSweep, p.aFrom, p.aTo, p.pri, p.pw, p.edge, p.rise, p.fall, p.priPattern, p.stagger, p.jitterPct, p.seed,
          p.burstPulses, p.burstGap, p.startDelay, p.intra, p.chirpBw, p.barkerLen, p.playPath, p.playFp, p.playRate, p.playStart,
          p.playLen, p.playLoop, p.playGap, p.chain, p.chainLoops, p.noise, p.snrDb, p.dcI, p.dcQ, p.iqGainDb, p.iqPhaseDeg,
          p.linewidth);
}
}  // namespace wire
