#pragma once
// Signal analysis of a file region (issue #111): the calculations of the
// Analysis window and of --analyze. Each one reads the channel output of a
// sample range (ChannelReader: the channel filter, or the file's samples)
// and has no ImGui, so the self-check (tools/analysis_check.cpp) and the
// command line use the same code as the window.
//
// The kinds that look at every sample (measurements, spectrum, pulses, the
// correlation search, signal detection) read the range in blocks, so a range can be the whole
// file. The others hold the samples in memory, and use at most maxSamples of
// them (AnaRes::used says how many).
#include <cstdint>
#include <memory>
#include <string>
#include <vector>

#include "dsp/density.h"
#include "dsp/engine.h"

enum class AnaKind : int {
    Measure = 0, Spectrum, Histogram, Constellation, Pulses, Correlation, Symbols, Cyclo, Demod, Detect, PhaseNoise, RangeDoppler, Identify,
    Count
};
constexpr int kAnaKinds = (int)AnaKind::Count;
// "measure", "spectrum", ... (the --analyze names), and the tab labels.
const char* anaKindName(AnaKind k);
const char* anaKindLabel(AnaKind k);
bool anaKindFromName(const std::string& s, AnaKind& out);

// The input: a sample range of a file and the channel that reads it.
struct AnaRegion {
    Source src;
    int64_t s0 = 0, s1 = 0;  // input samples [s0, s1)
    bool chanEnable = false;
    double chanOffset = 0, chanBw = 100e3;  // Hz
    int taps = 0, decim = 0;                // 0 = auto
    int64_t maxSamples = 16'000'000;        // outputs held in memory (the kinds that hold them)
    bool operator==(const AnaRegion&) const = default;
};

// --- measurements -------------------------------------------------------
struct MeasureParams {
    int nfft = 4096;
    int window = (int)WindowType::BlackmanHarris;
    bool operator==(const MeasureParams&) const = default;
};
struct MeasureRes {
    double meanDb = -200, peakDb = -200, paprDb = 0;  // dBFS (power), PAPR = peak - mean
    double dcI = 0, dcQ = 0, dcDb = -200;             // DC: mean I and Q, and its power over the total (dB)
    double gainImbDb = 0, phaseImbDeg = 0;            // I/Q imbalance (after the DC is removed)
    double carrierHz = 0;                             // the spectrum peak (absolute Hz, interpolated)
    double centroidHz = 0;                            // the power-weighted mean frequency (absolute Hz)
    double obwHz = 0, obwLo = 0, obwHi = 0;           // 99 % occupied bandwidth and its edges
    double bw26Hz = 0, bw26Lo = 0, bw26Hi = 0;        // -26 dB bandwidth (outermost bins) and its edges
    double noiseDb = -200;                            // noise floor: dBFS in one bin (the 20th percentile)
    double snrDb = 0;                                 // in the occupied bandwidth
    double rbwHz = 0;
    std::vector<double> f, psdDb;  // the spectrum it used (absolute Hz, dBFS in a bin)
};

// --- spectrum (Welch) ----------------------------------------------------
struct SpectrumParams {
    int nfft = 4096;  // issue #113: the larger sizes are a choice
    int window = (int)WindowType::BlackmanHarris;
    double overlap = 0.5;
    bool band = false;  // channel power and ACPR in [fLo, fHi]
    double fLo = 0, fHi = 0;  // absolute Hz
    bool density = false;      // also the persistence spectrum (issue #148)
    double densityStepDb = 0.5;
    bool operator==(const SpectrumParams&) const = default;
};
constexpr int kDensityCols = 2048;
struct SpectrumRes {
    std::vector<double> f, avgDb, maxDb, minDb;  // absolute Hz; dBFS in a bin
    double rbwHz = 0;
    int64_t averages = 0;
    double bandDb = -200;               // the power in [fLo, fHi] (dBFS)
    double acprLoDb = 0, acprHiDb = 0;  // the bands of the same width below and above, relative to it (dBc)
    double totalDb = -200;              // the power of the whole spectrum (dBFS)
    DensityImage density;               // empty when not asked for; up to kDensityCols columns
};

// --- histograms and CCDF -------------------------------------------------
enum class HistQty : int { I = 0, Q, AM, FM, PM, Count };
const char* histQtyName(HistQty q);
struct HistogramParams {
    int bins = 200;
    bool operator==(const HistogramParams&) const = default;
};
struct Histogram {
    double lo = 0, hi = 1;  // the edges of the bins
    std::vector<double> counts;
    double mean = 0, stdev = 0;
};
struct HistogramRes {
    Histogram h[(int)HistQty::Count];
    // CCDF of the power: P(power > mean + x dB), x from 0 in steps of ccdfStepDb.
    double ccdfStepDb = 0.05;
    std::vector<double> ccdfDb, ccdfProb;
    double papr1e2 = 0, papr1e3 = 0, papr1e4 = 0;  // x at a probability of 1 %, 0.1 %, 0.01 %
    double peakDb = 0;                             // the largest x
};

// --- constellation -------------------------------------------------------
enum class CarrierFix : int { None = 0, Manual, MeanFreq, PowerN, Count };
const char* carrierFixName(CarrierFix c);
struct ConstellationParams {
    int carrier = (int)CarrierFix::PowerN;
    double manualHz = 0;  // with Manual: the offset to remove (Hz from the channel center)
    int power = 4;        // with PowerN: x^power (2, 4 or 8)
    bool normalize = true;  // to an RMS magnitude of 1
    int bins = 160;
    int maxPoints = 20000;
    double symbolRate = 0;  // > 0: one point per symbol, at symbolT0 + k / symbolRate
    double symbolT0 = 0;    // s (file time)
    bool operator==(const ConstellationParams&) const = default;
};
struct ConstellationRes {
    double removedHz = 0;   // the frequency offset that was removed
    double scale = 1;       // the samples were multiplied by this (normalize)
    double extent = 1;      // the density grid covers [-extent, extent] on both axes
    int bins = 0;
    std::vector<float> density;  // bins x bins counts, row 0 = top (largest Q)
    std::vector<double> xs, ys;  // the points of the scatter
    double rmsMag = 0, magStdev = 0;  // of the points (after the scale)
};

// --- pulses ----------------------------------------------------------------
struct PulseParams {
    bool autoThreshold = true;
    double thresholdDb = 13;  // auto: dB over the noise floor; else dBFS
    double hysteresisDb = 3;
    double minWidthS = 0;  // shorter pulses are ignored
    int smooth = 1;        // moving-average samples of the power
    int maxPulses = 100000;
    int overlayPulses = 200;
    bool operator==(const PulseParams&) const = default;
};
struct Pulse {
    double toa = 0;    // 50 % crossing of the leading edge (s, file time)
    double width = 0;  // 50 % to 50 % (s)
    double pri = NAN;  // from the previous pulse (s); NaN for the first
    double peakDb = 0, meanDb = 0;  // dBFS
    double freqHz = 0;              // mean frequency in the pulse (absolute Hz)
    double chirpHzPerS = 0;         // slope of the frequency in the pulse
    double rise = NAN, fall = NAN;  // 10 % to 90 % (s)
};
struct PulseRes {
    std::vector<Pulse> pulses;
    bool truncated = false;  // more than maxPulses
    double noiseDb = -200, thresholdDb = -200;  // dBFS
    // PRI groups: the PRIs within 1 % of each other. One group: a fixed PRI;
    // a few: stagger; many: jitter.
    std::vector<double> priGroups;  // the mean of each group (s)
    double meanWidth = 0, meanPri = 0, dutyCycle = 0;
    // Overlay: the envelope of up to overlayPulses pulses, aligned on their TOA.
    std::vector<double> overlayT;                // s from the TOA
    std::vector<std::vector<float>> overlayDb;   // one row per pulse
};

// --- correlation -------------------------------------------------------------
struct CorrelationParams {
    bool search = false;     // false: autocorrelation of the region; true: find the template in [searchS0, searchS1)
    int64_t tmplS0 = 0, tmplS1 = 0;      // the template (input samples)
    int64_t searchS0 = 0, searchS1 = 0;  // where to look
    double threshold = 0.5;  // normalized correlation of a hit (0 to 1)
    int maxHits = 10000;
    bool operator==(const CorrelationParams&) const = default;
};
struct CorrPeak {
    double x = 0;  // lag (s) or time (s, file time)
    double v = 0;  // normalized correlation
};
struct CorrelationRes {
    bool search = false;
    std::vector<double> x, y;     // autocorrelation: lag (s) and |R|/R(0); search: time and score (max per pixel)
    std::vector<CorrPeak> peaks;  // autocorrelation: the strongest lags; search: the hits, in time order
    double tmplLen = 0;           // s
    bool truncated = false;       // more than maxHits
    std::string err;
};

// --- symbols -------------------------------------------------------------------
// The detector of the symbol clock: the power (shaped PSK, QAM), the size of
// its changes (OOK, ASK), or the size of the frequency changes (FSK, PSK with
// sharp edges).
enum class SymMethod : int { Envelope = 0, EnvChange, Transitions, Count };
enum class SymTrace : int { I = 0, Q, AM, FM, PM, Count };
const char* symMethodName(SymMethod m);
const char* symTraceName(SymTrace t);
struct SymbolParams {
    int method = (int)SymMethod::Transitions;
    double minRate = 0, maxRate = 0;  // search range (Hz); 0 = automatic
    double rate = 0;                  // > 0: use this rate in place of the estimate
    bool haveT0 = false;              // t0 is set; else the estimate
    double t0 = 0;                    // the time of a symbol center (s, file time)
    int trace = (int)SymTrace::FM;    // the trace for the cursors and the eye
    int eyeSymbols = 2;
    int eyeBins = 128;
    int power = 4;  // the x^power spectrum
    bool operator==(const SymbolParams&) const = default;
};
struct SymbolRes {
    double estRate = 0, estT0 = 0;  // the estimate
    double rate = 0, t0 = 0;        // what was used
    double lineSnrDb = 0;           // how far the symbol line is over the median of the search range
    std::vector<double> lineF, lineDb;    // spectrum of the detector, 0 to rate/2
    std::vector<double> powF, powDb;      // spectrum of x^power (Hz from the channel center)
    double powPeakHz = 0;                 // its peak
    double powCarrierHz = 0;              // peak / power: the carrier offset (Hz from the channel center)
    double powPeakDb = 0;                 // the peak over the median (dB)
    std::vector<float> traceT, traceY;    // the trace (s from AnaRes::t0), for the cursors
    std::vector<double> symT, symV;       // the trace at each symbol center
    int eyeW = 0, eyeH = 0;
    double eyeLo = 0, eyeHi = 1;          // the value range of the eye
    std::vector<float> eye;               // eyeH x eyeW counts, row 0 = top
};

// --- cyclostationary (FAM) ---------------------------------------------------
struct CycloParams {
    int np = 64;      // channelizer FFT size
    int maxP = 1024;  // the largest second FFT
    bool operator==(const CycloParams&) const = default;
};
struct CycloRes {
    int na = 0, nf = 0;          // alpha columns, frequency rows
    double aLo = 0, aHi = 0;     // alpha extent (Hz)
    double fLo = 0, fHi = 0;     // frequency extent (Hz from the channel center)
    std::vector<float> db;       // nf x na, row 0 = top (largest f); dB over the alpha = 0 peak
    std::vector<double> alpha, profileDb;  // max over f for each alpha (full resolution)
    std::vector<CorrPeak> peaks;           // the strongest alphas (x = alpha Hz, v = dB)
    int np = 0, p = 0, l = 0;
    int64_t samples = 0;
};

// --- digital demodulation ---------------------------------------------------
enum class DemodMode : int { OOK = 0, FSK, BPSK, QPSK, Count };
const char* demodModeName(DemodMode m);
struct DigitalParams {
    int mode = (int)DemodMode::FSK;
    double rate = 0;      // symbol rate (Hz); 0 = estimate it
    bool autoThreshold = true;
    double threshold = 0;  // OOK: linear amplitude; FSK: Hz from the channel center
    bool differential = false;  // BPSK, QPSK: a symbol is the phase change
    double loopGain = 0.02;     // timing loop (0 = fixed timing)
    int maxSymbols = 1'000'000;
    bool table = false;         // the reports also list each symbol
    bool operator==(const DigitalParams&) const = default;
};
// The error of the PSK symbols against the nearest ideal points (issue #149).
// Relative to the size of the ideal points, which for PSK is both their RMS and
// their peak. The ideal points come from the decisions: with many wrong
// decisions, the error is too small (unsure).
struct SymbolError {
    std::vector<float> evm;  // the length of the error vector, 1 = 100 %
    std::vector<float> mag;  // the magnitude error, 1 = 100 %
    std::vector<float> ph;   // the phase error (rad)
    double evmRms = NAN, evmPeak = NAN, magRms = NAN, phRms = NAN;
    size_t peakAt = 0;      // the symbol with the largest EVM
    double scale = 0;       // the magnitude of the ideal points, in the units of the symbols
    bool unsure = false;
    double evmDb() const;   // 20 log10(evmRms); the MER is this with the opposite sign
};
SymbolError symbolError(const std::vector<float>& i, const std::vector<float>& q, int bitsPerSymbol);

// --- the bit raster (issue #151) ----------------------------------------------
// A repeat length of the bits: the bits that are the same as the bit `len`
// before them, more than chance gives. score = the fraction of the bits that
// repeat (1 = all; for frames with random data, about the fraction of the
// frame that is the same in each frame: preamble, sync word, constant fields).
struct BitPeriod {
    int len = 0;
    double score = 0;
};
// The strongest repeat lengths from minLen to maxLen, the strongest first. A
// multiple of a shorter length with about the same score is left out. Uses the
// first kPeriodBits bits.
inline constexpr size_t kPeriodBits = size_t(1) << 19;
std::vector<BitPeriod> bitPeriods(const std::vector<uint8_t>& bits, int minLen, int maxLen, int maxCount);
// "0110 1001", or hexadecimal "0x2dd4" (4 bits for each digit). Spaces and _
// are left out. False for other characters.
bool parseBitPattern(const std::string& s, std::vector<uint8_t>& out);
// The starts of the occurrences of pat in bits (each bit XOR invert), that do
// not overlap, at most maxHits.
std::vector<size_t> findBits(const std::vector<uint8_t>& bits, const std::vector<uint8_t>& pat, bool invert, size_t maxHits);
// The rows of the raster: each row is `width` bits. With starts: a row at each
// start (to the next start at most); else at 0, width, 2 width ... Each start
// moves by offset bits. Column c of a row is bit start + c, when that is from
// max(start, 0) to end (start can be before bit 0).
struct BitRow {
    int64_t start = 0, end = 0;
};
std::vector<BitRow> bitRows(size_t nbits, int width, int64_t offset, const std::vector<size_t>* starts);

struct DigitalRes {
    double rate = 0;           // used
    double carrierHz = 0;      // PSK: the removed offset (Hz from the channel center)
    double threshold = 0;      // OOK, FSK: used
    std::vector<double> symT;  // s (file time)
    std::vector<float> soft, softQ;  // the decision values (PSK: I and Q after the carrier)
    std::vector<uint8_t> bits;       // one per byte, 0 or 1
    int bitsPerSymbol = 1;
    int firstBitSymbol = 0;  // the symbol of bits[0]: 1 for differential PSK (the first symbol gives no bits)
    bool truncated = false;
    SymbolError error;  // PSK; else empty
    std::vector<BitPeriod> periods;  // the repeat lengths of the bits (8 to 4096)
};

// --- signal detection ------------------------------------------------------
// A spectrogram of the region (rows of averaged FFTs), a threshold over the
// noise floor on each cell, and the cells over it linked from row to row into
// tracks (signals that cross stay apart): one detection for each signal, with
// its time and frequency extent. docs/MANUAL.md, "The detection calculations".
struct DetectParams {
    int nfft = 1024;
    int window = (int)WindowType::BlackmanHarris;
    double resolutionS = 0;     // the time of one row; 0 = automatic
    bool autoThreshold = true;
    double thresholdDb = 10;    // auto: dB over the noise floor; else dBFS in one bin
    double gapS = 0, gapHz = 0;  // join signals across gaps up to this; 0 = automatic (2 rows, 3 bins)
    double minBwHz = 0, minDurS = 0;  // smaller signals are ignored
    int maxRows = 2048;
    int maxSignals = 10000;
    bool operator==(const DetectParams&) const = default;
};
struct Detection {
    double t0 = 0, t1 = 0;          // s (file time), to the row resolution
    double fLo = 0, fHi = 0;        // absolute Hz, the edges of the outermost bins
    double fCenter = 0;             // the power-weighted mean frequency (absolute Hz)
    double powerDb = -200;          // the mean power of the signal in its rows (dBFS)
    double peakDb = -200;           // the largest cell (dBFS in one bin)
    double snrDb = 0;               // the mean of its cells over the noise floor
    int64_t cells = 0;
    int group = -1;                 // its index in the groups of detectGroups (detect.h)
    double bw() const { return fHi - fLo; }
    double duration() const { return t1 - t0; }
};
struct DetectRes {
    std::vector<Detection> sig;  // in time order
    bool truncated = false;      // more than maxSignals
    double noiseDb = -200, thresholdDb = -200;  // dBFS in one bin
    double rbwHz = 0, rowS = 0;
    int fftsPerRow = 0, rows = 0, nfft = 0;
    double searchLo = 0, searchHi = 0;  // the band that was searched (absolute Hz): the channel's passband
    // The spectrogram, max-pooled to at most 2048 x 1024: imgW time columns,
    // imgH frequency rows, row 0 = top (the largest frequency). dBFS in one bin.
    int imgW = 0, imgH = 0;
    double tLo = 0, tHi = 0, fLo = 0, fHi = 0;  // its extent (s, absolute Hz)
    std::vector<float> img;
    float dispLo = -100, dispHi = 0;  // a color range for it
};

// --- the request -----------------------------------------------------------
// --- phase noise (issue #150) ------------------------------------------------
struct PhaseNoiseParams {
    int perDecade = 20;              // points of the curve in a decade (fewer = smoother)
    double intLo = 0, intHi = 0;     // Hz: the offsets of the integrated phase error; 0 = the end of the curve
    bool operator==(const PhaseNoiseParams&) const = default;
};
struct PhaseSpur {
    double f = 0, dbc = 0;  // offset (Hz), level of one sideband (dBc)
};
struct PhaseNoiseRes {
    double carrierHz = 0;             // absolute Hz, the mean
    double driftHzS = 0;              // the linear drift that was removed (Hz/s)
    std::vector<double> f, l;         // the curve without the spurs: offset (Hz), L(f) (dBc/Hz)
    std::vector<PhaseSpur> decades;   // the curve at 1, 10, 100 ... Hz (dBc/Hz)
    std::vector<PhaseSpur> spurs;     // by offset
    double fLo = 0, fHi = 0;          // the offsets of the curve
    double intLo = 0, intHi = 0;      // the offsets used for the two values below
    double rmsRad = NAN, jitterS = NAN;  // with the spurs; the jitter needs a carrier over 0 Hz
    std::string warn;                 // why the result can be wrong
};

// --- range-Doppler map (issue #152) ---------------------------------------------
// A coherent pulse train with a fixed PRI: the matched filter of each pulse
// interval with a reference pulse (delay), then an FFT over the pulses at each
// delay (Doppler). The pulses come from the pulse detection (the settings of the
// Pulses tab); only those within pulseDb of the strongest are used (the direct
// pulses, not the echoes). docs/MANUAL.md, "The range-Doppler calculations".
inline constexpr double kLightSpeed = 299792458.0;  // m/s
enum class RdRef : int { Mean = 0, Pulse, Template, Count };
const char* rdRefName(RdRef r);
struct RangeDopplerParams {
    int reference = (int)RdRef::Mean;   // the mean of the pulses (phase aligned), one pulse, or a template
    int refPulse = 0;                   // RdRef::Pulse: the pulse, from 0 (the first used)
    int64_t tmplS0 = 0, tmplS1 = 0;     // RdRef::Template (input samples)
    int pulses = 256;                   // in the coherent interval: the first of the region
    double pulseDb = 10;                // the pulses used: within this of the strongest
    int rangeWindow = (int)WindowType::Rect;             // on the reference (lower range sidelobes)
    int dopplerWindow = (int)WindowType::BlackmanHarris;  // over the pulses
    bool removeZero = false;            // subtract the mean over the pulses at each delay (zero Doppler)
    double delayLo = 0, delayHi = 0;    // s from each pulse; hi 0 = the PRI less the reference
    double rangeDb = 60;                // the points and the colors: down to the peak minus this
    std::vector<int64_t> gaps;          // input samples where the recording has a gap (its SigMF annotations)
    bool operator==(const RangeDopplerParams&) const = default;
};
// The starts of the gaps that wvt's recorder wrote as SigMF annotations ("samples dropped").
std::vector<int64_t> recordingGaps(const std::vector<SigmfAnnotation>& annotations);
struct RdPoint {
    double delayS = 0, rangeM = NAN;     // range: c delay / 2 (monostatic)
    double dopplerHz = 0, speedMps = NAN;  // speed: Doppler c / (2 fc), > 0 = toward the radar; NaN without fc
    double db = 0;                       // 0 dB: an echo the size of the reference
};
struct RangeDopplerRes {
    int pulses = 0, pulsesFound = 0;     // used; detected in the region (all levels: also the echoes)
    int weaker = 0;                      // detected, but more than pulseDb under the strongest
    double pri = 0, prf = 0, firstPulse = 0;  // s, Hz, s (file time)
    double refLen = 0;                   // s
    double fc = 0;                       // the channel center (Hz); 0: no speeds
    double delayLo = 0, delayHi = 0;     // s
    double dopplerStep = 0;              // Hz between the columns (the FFT has 2x zero padding)
    double peakDb = -200, floorDb = -200;  // the strongest cell, the median cell
    // The map in dB: imgW columns (Doppler from -prf/2) by imgH rows (delay from
    // delayLo); a row is the largest of its delays when there are more than 1024.
    std::vector<float> img;
    int imgW = 0, imgH = 0;
    std::vector<RdPoint> points;         // the strongest first, at most 100
    std::string warn;
    double speedOf(double hz) const;     // NaN without fc
    double rangeOf(double s) const;
};

// --- identification --------------------------------------------------------
// A best guess of what one signal is, in two parts that are not equally sure:
// the form of the signal (from its samples: "2-FSK, 9600 Bd"), and the known
// kinds of signal that have this form at this frequency (from a table).
// identify.h has the steps; docs/MANUAL.md, "The identification calculations".
enum class IdentForm : int {
    Carrier = 0, AM, FM, OOK, FSK2, FSK4, BPSK, QPSK, PSK8, QAM, OFDM, NoiseLike, SSB, Chirp, Pulsed, Count
};
const char* identFormName(IdentForm f);  // "2-FSK"
const char* identFormKey(IdentForm f);   // "fsk2", for the reports
// How sure: in words, not in percent, because nothing was calibrated.
enum class IdentLevel : int { Low = 0, Medium, High };
const char* identLevelName(IdentLevel l);  // "low", "medium", "high"

// What was measured. NaN: not measured, or not found.
struct IdentFeatures {
    double centerHz = NAN, bwHz = NAN;     // the band of the signal (absolute Hz), 99 % of its power without the noise
    double snrDb = NAN;                    // in that band
    double seconds = 0;                    // the length that the form was measured on (one burst when there are bursts)
    double carrierFrac = NAN;              // the power in the strongest line / the power of the signal
    double amShare = NAN;                  // the part of the sidebands that is in the envelope: 1 = AM, 0 = FM
    double envKurt = NAN;                  // mean |x|^4 / (mean |x|^2)^2 without the noise: 1 = constant, 2 = like noise
    double allKurt = NAN;                  // the same over the region, with the time that the signal is off
    bool gated = false;                    // it goes on and off in the region
    int bursts = 0;                        // the times that it is on
    double duty = NAN, widthS = NAN, priS = NAN;  // the medians over the bursts
    double widthSpread = NAN, priSpread = NAN;    // the median difference from them, relative
    double rate = NAN, rateLineDb = NAN;   // the symbol rate, and its line over the median
    int fskLevels = 0;                     // 2 or 4 when the frequency has levels
    double fskSpacingHz = NAN, fskError = NAN;    // between the levels; RMS distance to them over half the spacing
    double pskR[4] = {NAN, NAN, NAN, NAN};  // how well the phase steps fit 1, 2, 4, 8 phases (0 to 1)
    double symKurt = NAN;                  // envKurt at the symbol centers: 1 = one amplitude, 1.3 = 16-QAM
    double chirpHzPerS = NAN, chirpFit = NAN;     // the size of the slope, and the fraction of the time that has it
    int chirpDir = 0;                      // 1 up, -1 down, 0 both
    double ofdmUsefulS = NAN, ofdmCorr = NAN, ofdmSigma = NAN;  // the repeat of the cyclic prefix: lag, size, size over the noise
    int islands = 1;                       // separate bands that have power
};
struct IdentGuess {
    IdentForm form = IdentForm::Carrier;
    double score = 0;                      // 0 to 1, only to rank them
    IdentLevel level = IdentLevel::Low;
    std::string text;                      // "2-FSK, 9.6 kBd, 4.8 kHz between the levels"
    std::vector<std::string> why;
};
struct IdentMatch {
    std::string name, where;               // "AIS (ships)", "worldwide"
    double score = 0;
    IdentLevel level = IdentLevel::Low;
    std::vector<std::string> why;
};
struct IdentRes {
    IdentFeatures feat;
    std::vector<IdentGuess> forms;     // the best first; empty = unknown
    std::vector<IdentMatch> matches;   // the best first; empty = nothing in the table fits
    std::vector<std::string> notes;    // what limits the result
    std::vector<double> f, psdDb;      // the spectrum it used (absolute Hz, dBFS in a bin)
};

struct AnaReq {
    AnaKind kind = AnaKind::Measure;
    AnaRegion reg;
    MeasureParams measure;
    SpectrumParams spectrum;
    HistogramParams hist;
    ConstellationParams cons;
    PulseParams pulse;
    CorrelationParams corr;
    SymbolParams sym;
    CycloParams cyclo;
    DigitalParams digital;
    DetectParams detect;
    PhaseNoiseParams phase;
    RangeDopplerParams rdop;
    bool operator==(const AnaReq&) const = default;
};

struct AnaRes {
    AnaReq req;
    std::string err;  // why there is no result
    double rate = 0;  // channel output rate
    double center = 0;  // channel center (absolute Hz)
    int64_t wanted = 0, used = 0;  // outputs in the region, and outputs the kind used
    double t0 = 0;                 // file time of the first output used
    double seconds = 0;            // time taken
    bool gpu = false;              // FFTs ran on the GPU (the template search, the cyclostationary analysis, the detection)
    MeasureRes measure;
    SpectrumRes spectrum;
    HistogramRes hist;
    ConstellationRes cons;
    PulseRes pulse;
    CorrelationRes corr;
    SymbolRes sym;
    CycloRes cyclo;
    DigitalRes digital;
    DetectRes detect;
    PhaseNoiseRes phase;
    RangeDopplerRes rdop;
    IdentRes ident;
};

// r with only the settings of r.kind (the others at their defaults), so that
// a change on one tab does not make the result of another tab old.
AnaReq anaOnlyKind(const AnaReq& r);

std::shared_ptr<AnaRes> computeAnalysis(const AnaReq& r, const CancelFn& cancelled, Progress* progress = nullptr);

// --analyze-opt: sets one setting of r from "key" and "value" (times in
// seconds of file time, at r.reg.src.fs). False with err on a bad key or
// value. analysisOptionHelp() lists the keys.
bool anaSetOption(AnaReq& r, const std::string& key, const std::string& value, std::string& err);
// "key=value,key=value": each one through anaSetOption.
bool anaSetOptions(AnaReq& r, const std::string& list, std::string& err);
const char* analysisOptionHelp();
// The cells of a density that have counts, at their centers, column by column (for the reports).
struct DensityCell {
    double f = 0, db = 0, frac = 0;
};
std::vector<DensityCell> densityCells(const DensityImage& d);

// The result as text (--analyze --analyze-out): a header of "# " lines and
// CSV rows.
std::string analysisReport(const AnaRes& r);
// The same values as JSON (--analyze-format json): numbers at full precision,
// null for a value that is not known.
std::string analysisReportJson(const AnaRes& r);

// Building blocks (also for the self-check) -----------------------------------
// Welch average of n samples: nfft-point FFTs with the window, at a hop of
// nfft * (1 - overlap). Powers per bin are fftshifted and scaled so that a
// full-scale tone in one bin reads 1 (0 dBFS). avg, mx, mn get nfft values.
// Returns the number of FFTs (0 when n < nfft: then one zero-padded FFT).
int64_t welchPsd(const cf* x, int64_t n, int nfft, int window, double overlap, std::vector<double>& avg,
                 std::vector<double>& mx, std::vector<double>& mn);
// The equivalent noise bandwidth of a window, in bins.
double windowEnbw(int window, int n);
// The strongest spectral line of v (real) between rates lo and hi (Hz, at
// sample rate fs), interpolated. The spectrum (0 to fs/2, dB) goes to f, db.
double strongestLine(const std::vector<float>& v, double fs, double lo, double hi, std::vector<double>* f = nullptr,
                     std::vector<double>* db = nullptr, double* snrDb = nullptr, std::complex<double>* phasor = nullptr);
int nextPow2(int64_t n);

// Symbol cursors in a plot that shows [lo, hi] (s): the symbol centers
// t0 + k / rate in it (none when more than maxCursors), S0 (the first one
// after the left 2 % of the plot) and the rate handle, n symbols after S0
// (80 % of the way across).
struct SymbolCursors {
    std::vector<double> xs;
    double s0 = 0, handle = 0;
    int n = 0;
};
SymbolCursors symbolCursors(double rate, double t0, double lo, double hi, int maxCursors = 2000);
// The rate that puts the handle, n symbols after s0, at x. 0 when x is not after s0.
inline double rateFromHandle(double s0, double x, int n) { return n > 0 && x > s0 ? n / (x - s0) : 0; }
