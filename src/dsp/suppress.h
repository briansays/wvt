#pragma once
// Suppression of the signals that match RF parameters (issue #161,
// docs/design/suppression-plan.md). No ImGui: the Suppression window, the
// export, --suppress and the self-check (tools/suppress_check.cpp) use it.
//
//   1. suppressScan: signal detection (detect.h) on a time range and a band
//      of a file, at the full rate, and the picture of its spectrogram;
//   2. suppressMatch / suppressBoxes: the signals that the rules select,
//      as time-frequency boxes;
//   3. Suppressor: the file's samples with the boxes attenuated. An STFT
//      (Hann windows, a hop of 1/4 window) gets a gain mask: 1 outside the
//      boxes, the attenuation inside, with raised-cosine ramps between. Only
//      the frames that a box reaches are changed, and the samples that no
//      such frame covers are the file's own, bit for bit. Before the STFT,
//      Cancel subtracts a tone or chirp fitted to each box, and Interpolate
//      replaces short wideband boxes with AR predictions from both sides;
//   4. suppressPreview (instant, on the picture) and suppressRender (the
//      true result, as the same picture) for the before / after view.
#include <atomic>
#include <cmath>
#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include "common/json.h"
#include "dsp/analysis.h"
#include "dsp/detect.h"
#include "dsp/engine.h"

// One parameter of a rule: the signals with lo <= value <= hi. Off: any value.
struct SuppressRange {
    bool on = false;
    double lo = 0, hi = 0;
    bool has(double v) const { return !on || (v >= lo && v <= hi); }
    bool operator==(const SuppressRange&) const = default;
};

// The rules: a signal matches when each parameter that is on has its value
// in range (all of them: AND). With none on, every signal matches.
struct SuppressRules {
    SuppressRange freq;   // the center frequency (absolute Hz)
    SuppressRange bw;     // Hz
    SuppressRange dur;    // s
    SuppressRange power;  // dBFS, the mean power
    SuppressRange snr;    // dB
    SuppressRange time;   // s (file time): the signal starts in it
    SuppressRange sk;     // the spectral kurtosis (SuppressShape::sk)
    bool operator==(const SuppressRules&) const = default;
};
// sk: the signal's spectral kurtosis, NaN when unknown (a rule on it then fails).
bool suppressMatch(const Detection& d, const SuppressRules& r, double sk = NAN);

// Rules from one signal (a click on a detection): each chosen parameter gets
// the range value +/- pct % of |value|. Power and SNR are in dB, where a
// percentage has no meaning: they get value +/- db. The spectral kurtosis gets
// value +/- skTol. The rules not chosen stay as they are.
struct SuppressFill {
    double pct = 5;  // %, for the center frequency, bandwidth, duration and start time
    double db = 3;   // for the power and the SNR
    double skTol = 0.3;
    bool freq = true, bw = true, dur = true, power = false, snr = false, time = false, sk = false;
    bool operator==(const SuppressFill&) const = default;
};
void suppressRulesFrom(const Detection& d, const SuppressFill& f, SuppressRules& r, double sk = NAN);

// How much and how gently.
// How the gain in a box is set.
//   Fixed: every cell gets the attenuation.
//   Adaptive: a Wiener-type gain min(1, 2 N / P) (N the local noise in a bin,
//     P the cell's power smoothed over 5 bins), no lower than the attenuation;
//     then noise tops the cell up to min(P, N). A strong signal is removed to
//     the noise floor, a cell under twice the noise is left as it was, and
//     there is no hole.
//   Cancel: first subtracts a tone or a chirp fitted to each box, block by
//     block (it follows a carrier that drifts), then the adaptive gain on what
//     is left. The noise under the signal stays as it was.
enum class SuppressMethod : int { Fixed = 0, Adaptive, Cancel, Count };
inline constexpr double kAdaptiveBeta = 2;  // cells under this times the noise are not changed
const char* suppressMethodName(SuppressMethod m);  // "fixed", "adaptive", "cancel"
// Adaptive and Cancel use the adaptive gain.
inline bool suppressAdaptive(int method) {
    return method == (int)SuppressMethod::Adaptive || method == (int)SuppressMethod::Cancel;
}
// A block of a box's tone model (Cancel): over samples [c - L/2, c + L/2), with
// a Hann window, a e^(i 2 pi (f u + k u^2 / 2)) with u = (s - c) / fs. The
// blocks of a box are L/2 apart, so their windows add up to 1.
struct SuppressTone {
    int64_t c = 0;
    int L = 0;
    double f = 0, k = 0;  // Hz from fc at c, Hz/s
    double re = 0, im = 0;  // a
};

struct SuppressParams {
    int method = (int)SuppressMethod::Adaptive;
    double attenuationDb = 40;    // in the boxes (adaptive: the most); kSuppressFullDb or more = removed
    double marginS = 0, marginHz = 0;  // added on each side of each box
    double rampS = 0, rampHz = 0;      // the taper outside the box; 0 = automatic (one window, two bins of its STFT)
    bool noiseFill = false;            // fixed: put noise at the local noise floor in place of what is removed (adaptive always does)
    int nfft = 0;                      // of the STFT (a power of two, 64 to 65536); 0 = for each box (suppressAutoNfft)
    bool shaped = true;                // the signal's own cells, not its whole box (where boxes have a shape)
    bool interpolate = false;          // short wideband boxes: the samples from AR models of both sides (suppressGapBox)
    bool operator==(const SuppressParams&) const = default;
};
inline constexpr double kSuppressFullDb = 200;
// Interpolate: a box at least half the capture wide and at most this many
// samples long (with the margin) is cut out in the full band, and its samples
// are predicted from an AR model (Burg) of the samples before and of those
// after, cross-faded, plus noise at the models' prediction error.
inline constexpr int64_t kSuppressMaxGap = 16384;
inline constexpr int kSuppressGapOrder = 32;

// A box: [t0, t1] (s, file time) by [fLo, fHi] (absolute Hz), before the margins.
// The shape of a signal: its cells in the scan's spectrogram (over the
// threshold, and not of another signal that crosses its box). Cell (r, k) is
// [t0 + r dt, t0 + (r + 1) dt] by [f0 + k df, f0 + (k + 1) df]; on is
// rows x bins, row-major.
//
// sk: the spectral kurtosis of the signal (Nita and Gary): in each of its cells,
// V = (M + 1) / (M - 1) (M S2 / S1^2 - 1) over the M FFTs of the cell's row
// (S1 the sum of |X|^2, S2 of |X|^4), the mean of V over its cells weighted by
// their power. About 0: a constant envelope (a carrier, FM, a chirp, FSK); about
// 1: like noise (OFDM, spread spectrum); over 1: pulsed or on and off within a
// row (radar, bursts). NaN with rows of one FFT.
struct SuppressShape {
    double t0 = 0, f0 = 0, dt = 0, df = 0;
    int rows = 0, bins = 0;
    double sk = NAN;
    std::vector<uint8_t> on;
    bool operator==(const SuppressShape& o) const {
        return t0 == o.t0 && f0 == o.f0 && dt == o.dt && df == o.df && rows == o.rows && bins == o.bins &&
               (sk == o.sk || (std::isnan(sk) && std::isnan(o.sk))) && on == o.on;
    }
};
struct SuppressBox {
    double t0 = 0, t1 = 0, fLo = 0, fHi = 0;
    // With SuppressParams::shaped, only these cells (grown by a cell and the
    // margin, with the ramp around them) are suppressed. Null: the whole box.
    std::shared_ptr<const SuppressShape> shape;
    bool operator==(const SuppressBox& o) const {
        return t0 == o.t0 && t1 == o.t1 && fLo == o.fLo && fHi == o.fHi &&
               (shape == o.shape || (shape && o.shape && *shape == *o.shape));
    }
};
// The boxes of the signals in sig that match r.
// The STFT size for a box with nfft = 0: fs sqrt(duration / bandwidth) (the
// window as much shorter than the box as its bin is narrower than the band),
// to the nearest power of two from 64 to 65536.
int suppressAutoNfft(const SuppressBox& b, double fs);
// With p.interpolate, whether box b is filled in (see kSuppressMaxGap), and
// its samples [g0, g1).
bool suppressGapBox(const SuppressBox& b, const SuppressParams& p, double fs, int64_t& g0, int64_t& g1);

// shapes: one for each signal (or empty), for SuppressBox::shape.
std::vector<SuppressBox> suppressBoxes(const std::vector<Detection>& sig, const SuppressRules& r,
                                       const std::vector<std::shared_ptr<const SuppressShape>>& shapes = {});

// The gain mask at time t (s) and frequency f (absolute Hz): 1 outside every
// box and its ramp, the attenuation inside a box, a raised-cosine taper
// between. fs: the file's rate (for the automatic ramps).
struct SuppressMask {
    struct B {
        double t0, t1, f0, f1;  // with the margins (a shape: its whole extent, with the ramp)
        int shape = -1;         // in soft, or -1: the box
        double rampS = 0, rampHz = 0;  // its ramps
        int nfft = 1024;               // its STFT size
    };
    // A shape as weights from 0 to 1 at the centers of its cells: 1 on the
    // cells (grown), a raised-cosine taper over the ramp, 0 beyond.
    struct Soft {
        double t0 = 0, f0 = 0, dt = 0, df = 0;  // the center of cell (0, 0), the cell size
        int rows = 0, bins = 0;
        std::vector<float> w;
        double at(double t, double f) const;  // bilinear; 0 outside
    };
    std::vector<B> boxes;  // by t0
    std::vector<Soft> soft;
    double rampS = 0, rampHz = 0, depth = 0;  // the largest ramps of the boxes; depth: 1 - the linear gain in a box
    double gain(double t, double f) const;
    // The reduction (1 - gain) of box b at (t, f): 0 to depth.
    double reduction(const B& b, double t, double f) const;
};
SuppressMask suppressMask(const std::vector<SuppressBox>& boxes, const SuppressParams& p, double fs);

// The suppressed samples of a file. Immutable after construction: one can be
// shared by many threads.
class Suppressor {
public:
    // With Cancel, it fits the tones here (it reads each box once); cancelled
    // stops that, and the suppressor then cancels only what it fitted.
    Suppressor(const Source& src, const std::vector<SuppressBox>& boxes, const SuppressParams& p,
               const CancelFn& cancelled = nullptr);
    // Samples [s0, s0 + n) into out (samples outside the file are zero).
    // False when cancelled.
    bool read(int64_t s0, int64_t n, cf* out, const CancelFn& cancelled) const;
    int nfft() const { return n_; }  // the largest STFT size of the passes
    // False when no box comes near [s0, s0 + n): read gives the file's samples.
    bool touches(int64_t s0, int64_t n) const;
    // The boxes (with the margins) that overlap [s0, s1) in time.
    int boxesIn(int64_t s0, int64_t s1) const;
    // The frames that read changed so far (for the reports and the self-check).
    int64_t framesChanged() const { return changed_; }
    // Cancel: the blocks of the tone models that carry a tone, by c.
    const std::vector<SuppressTone>& tones() const { return tones_; }

private:
    // One pass for each STFT size, from the smallest; each one reads the one before.
    struct Stage {
        SuppressMask mask;
        int n = 1024;
        std::vector<float> w;
    };
    bool readStage(size_t i, int64_t s0, int64_t n, cf* out, const CancelFn& cancelled) const;
    void fitTones(const std::vector<SuppressBox>& boxes, const CancelFn& cancelled);
    void subtractTones(int64_t s0, int64_t n, cf* y) const;  // y -= the tone models on [s0, s0 + n)
    void fillGaps(int64_t s0, int64_t n, cf* y) const;       // the interpolated boxes on [s0, s0 + n)
    std::vector<std::pair<int64_t, int64_t>> gaps_;          // [g0, g1) samples, by g0
    Source src_;
    std::vector<SuppressTone> tones_;
    std::vector<std::pair<int64_t, int64_t>> toneSpans_;  // [a, b) samples that the models reach, by a
    int toneL_ = 0;  // the largest L
    std::vector<Stage> stages_;
    SuppressParams p_;
    int n_ = 0;
    mutable std::atomic<int64_t> changed_{0};
};

// --- the scan ----------------------------------------------------------------
// Detection on [s0, s1) of a file, at the file's rate, in [bandLo, bandHi]
// (absolute Hz; both 0 = the whole capture).
struct SuppressScanReq {
    Source src;
    int64_t s0 = 0, s1 = 0;
    double bandLo = 0, bandHi = 0;
    DetectParams detect;
    bool operator==(const SuppressScanReq&) const = default;
};
// The spectrogram's layout: rows of F FFTs of nfft points at a hop of nfft / 2.
struct SuppressGeom {
    int nfft = 0, window = 0;
    int64_t hop = 0, F = 1, frames = 0, rows = 0;
    bool operator==(const SuppressGeom&) const = default;
};
struct SuppressScanRes {
    SuppressScanReq req;
    std::string err;
    DetectRes detect;  // the signals and the "before" picture
    std::vector<std::shared_ptr<const SuppressShape>> shapes;  // one for each signal in detect.sig
    SuppressGeom geom;
    double seconds = 0;
};
std::shared_ptr<SuppressScanRes> suppressScan(const SuppressScanReq& r, const CancelFn& cancelled, Progress* progress = nullptr);

// The "after" picture at once: d.img with the mask applied to each pixel by
// p.method (the noise at d.noiseDb). out gets d.imgW x d.imgH values.
void suppressPreview(const DetectRes& d, const SuppressMask& m, const SuppressParams& p, std::vector<float>& out);

// --- the render: the true "after" picture ------------------------------------
struct SuppressRenderReq {
    SuppressScanReq scan;  // the region and the band of the picture
    SuppressGeom geom;
    std::vector<SuppressBox> boxes;
    SuppressParams params;
    bool operator==(const SuppressRenderReq&) const = default;
};
struct SuppressRenderRes {
    SuppressRenderReq req;
    std::string err;
    std::vector<float> img;  // the size and the extent of the scan's picture
    int imgW = 0, imgH = 0;
    // The result in numbers, from the spectrograms before and after (cells of
    // one row by one bin). In the boxes: the cells whose center has the full
    // attenuation of the mask; outside: the cells that no box or ramp reaches.
    int64_t inCells = 0, outCells = 0;
    double inChangeDb = 0;    // the power in the boxes, after over before
    double inOverNoiseDb = 0;  // the mean power in the boxes after, over the noise floor
    double outChangeDb = 0;   // the power outside, after over before (0 = unchanged)
    double outMaxDb = 0;      // the largest change of one cell outside (absolute)
    double noiseDb = -200;    // the noise floor of the before spectrogram (dBFS in one bin)
    double seconds = 0;
};
std::shared_ptr<SuppressRenderRes> suppressRender(const SuppressRenderReq& r, const CancelFn& cancelled,
                                                  Progress* progress = nullptr);

// --- the settings as JSON (the session, --suppress) ---------------------------
// {"detect": {...}, "rules": {"freq": {"lo": .., "hi": ..}, ...}, "attenuation_db": ..,
// ...}: a rule that is off is left out. The detect keys are those of the
// Analysis window's session state.
std::string suppressToJson(const DetectParams& d, const SuppressRules& r, const SuppressParams& p);
// Missing keys keep their value; a rule that is missing is off. False with
// err (and nothing changed) on a bad value.
bool suppressFromJson(const JsonValue& v, DetectParams& d, SuppressRules& r, SuppressParams& p, std::string& err);

// The core:generator of the annotations of the suppressed signals in an export.
inline constexpr const char* kSuppressGenerator = "wvt suppress";
