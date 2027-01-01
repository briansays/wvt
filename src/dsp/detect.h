#pragma once
// The stages of signal detection (AnaKind::Detect, issue #121), apart so that
// each one can be tested on a made-up spectrogram:
//   1. the spectrogram of the region (in analysis.cpp: it reads the file);
//   2. detectNoiseFloor: a robust noise floor, for the threshold;
//   3. detectGroups: the cells over the threshold, linked into signals;
//   4. detectMeasure: the time, band, power and SNR of each signal;
// and detectImage, the picture of the spectrogram for the Analysis window.
#include <cstdint>
#include <functional>
#include <string>
#include <vector>

#include "dsp/analysis.h"
#include "io/iq_file.h"

// The spectrogram: rows x nfft cells of the mean power in each bin (linear,
// fftshifted: bin nfft / 2 is the center frequency), row-major.
struct DetectGrid {
    int64_t rows = 0;
    int nfft = 0;
    std::vector<double> cell;
    double* row(int64_t r) { return &cell[(size_t)(r * nfft)]; }
    const double* row(int64_t r) const { return &cell[(size_t)(r * nfft)]; }
};

// The noise floor (linear, one bin) of bins [ka, kb) of a grid whose rows
// each average fftsPerRow FFTs: the 20th percentile over time of each bin (a
// signal that is on for most of the region does not raise it), and of those
// the lowest quarter (the bins of signals that are always on do not raise it),
// corrected for the average of fftsPerRow FFTs.
double detectNoiseFloor(const DetectGrid& g, int ka, int kb, int64_t fftsPerRow);

// The cells of one signal: the rows and bins it covers, and its power.
struct DetectGroup {
    int64_t r0 = INT64_MAX, r1 = -1;
    int k0 = INT32_MAX, k1 = -1;
    int64_t cells = 0;
    double sum = 0, sumK = 0, peak = 0;
    std::vector<int> occ;  // the rows in which each bin from k0 is on
    void add(int64_t rw, int k, double v);
    void merge(const DetectGroup& o);
    // The band: the outermost bins that are on in at least 2 % as many rows
    // as the busiest bin (the cells that another signal adds where it crosses
    // or touches this one do not widen it).
    void band(int& a, int& b) const;
};

struct DetectGroupParams {
    int ka = 0, kb = 0;   // the searched bins: [ka, kb)
    double thr = 0;       // linear, one bin
    int64_t gapRows = 2;  // a track goes on across this many rows without cells
    int gapBins = 3;      // cells this many bins apart are one run
    int64_t maxRuns = 16 << 20;
};
enum class DetectGroupStatus { Ok, TooManyCells, Cancelled };

// The cells of g over thr, linked into signals: the runs of cells in each
// row, the tracks that link them from row to row (so that signals that cross
// stay apart), the tracks that are one signal across a crossing, and the weak
// parts at the edges of a strong signal. Some groups in out can be empty
// (cells == 0): they were merged into others.
// owner (optional): for each cell of g, the index in out of the signal that
// has it, or -1 (under the threshold). The cells of a transient (a keying or
// phase step) are of the signal that makes it. With status Ok only.
DetectGroupStatus detectGroups(const DetectGrid& g, const DetectGroupParams& p, const std::function<bool()>& cancelled,
                               std::vector<DetectGroup>& out, std::vector<int>* owner = nullptr);

// How the grid maps to time and frequency, for detectMeasure.
struct DetectScale {
    double center = 0;  // Hz, the center frequency (bin nfft / 2)
    double binHz = 0;
    double enbw = 1;      // of the window, in bins
    double noiseLin = 0;  // the noise floor (linear, one bin)
    std::function<double(int64_t)> rowTime;  // the time (s) of the start of a row
};

// The signals of the groups (at least 2 cells, and at least minBwHz wide and
// minDurS long), in time order, at most maxSignals (then truncated is set).
void detectMeasure(const std::vector<DetectGroup>& groups, int nfft, const DetectScale& s, const DetectParams& p,
                   std::vector<Detection>& out, bool& truncated);

// The grid max-pooled to at most 2048 x 1024 into d.img (dBFS in one bin).
void detectImage(const DetectGrid& g, DetectRes& d);

// The region and channel filter to analyze one signal `u` of `d` with another
// kind (issue #121): g (the region that d is for) with the time of the signal
// in [lo, hi) and a channel on its band (20 % wider). For the pulses, the time
// has a margin, so that the first and last edges and some noise are in it. For
// the identification too, and the channel is 50 % wider: it measures the noise
// beside the signal.
AnaRegion detectRegion(const AnaRegion& g, const DetectRes& d, const Detection& u, AnaKind kind, int64_t lo, int64_t hi);

// The core:generator of the annotations that wvt writes for detected signals.
inline constexpr const char* kDetectGenerator = "wvt detect";

// The signals as SigMF annotations: their samples at the file's sample rate
// fs (file time 0 is sample 0), their band, the label "signal N" (N from 1,
// in time order) and a comment with the center, power and SNR.
std::vector<SigmfAnnotation> detectAnnotations(const std::vector<Detection>& sig, double fs);
