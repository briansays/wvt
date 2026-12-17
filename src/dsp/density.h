#pragma once
// The persistence (density) spectrum (issue #148): how often each power level
// occurs at each frequency, over many single FFTs. Each FFT puts one count in
// each column, so the fractions of a column add up to 1.
//
// DensityGrid collects the counts (the live spectrum thread, and the Spectrum
// tab of the Analysis window); DensityImage is the result to draw.
#include <algorithm>
#include <bit>
#include <cmath>
#include <cstdint>
#include <vector>

// 10 log10(p), within 0.04 dB. A loop over it can use SIMD. p = 0 gives -380 dB.
inline float fastDb(float p) {
    const auto b = std::bit_cast<uint32_t>(p);
    const float m = std::bit_cast<float>((b & 0x007fffffu) | 0x3f800000u);  // [1, 2)
    const float e = (float)((int)((b >> 23) & 0xff) - 127);
    return 3.01029996f * (e + (-0.33582878f * m + 2.f) * m - 1.65871022f);
}

struct DensityImage {
    uint64_t gen = 0;  // live: LiveRows::gen
    int cols = 0, levels = 0;
    double f0 = 0, f1 = 0;    // the edges of the columns (absolute Hz)
    double db0 = 0, step = 1;  // level k has the powers db0 + [k, k + 1) * step (dBFS in one bin)
    std::vector<float> frac;  // levels * cols, the lowest level first: the fraction of the FFTs
    float peak = 0;           // the largest fraction
    double ffts = 0;          // the FFTs in it (live, with a decay: the effective number)

    // The fraction at f, db; NaN outside the image.
    float at(double f, double db) const {
        if (!(f >= f0 && f < f1)) return NAN;
        const double k = std::floor((db - db0) / step);
        if (!(k >= 0 && k < levels)) return NAN;
        const int c = std::min(cols - 1, (int)((f - f0) / (f1 - f0) * cols));
        return frac[(size_t)k * (size_t)cols + (size_t)c];
    }
};

class DensityGrid {
public:
    static constexpr double kLo = -180, kHi = 10;  // dBFS; powers outside are in the end levels

    void reset(int cols, double stepDb) {
        cols_ = std::max(1, cols);
        step_ = std::clamp(stepDb, 0.1, 10.0);
        levels_ = (int)std::ceil((kHi - kLo) / step_);
        w_.assign((size_t)levels_ * (size_t)cols_, 0.f);
        total_ = 0;
        unit_ = 1;
    }
    int cols() const { return cols_; }
    double total() const { return total_ / unit_; }

    // One FFT: the fftshifted powers of n bins, times norm (dBFS in one bin). n is a
    // multiple of the columns, or less than them; more bins in a column: the largest one counts,
    // as in the waterfall.
    void add(const float* pw, int n, float norm) {
        const int per = std::max(1, n / cols_), m = std::min(cols_, n);
        const float inv = (float)(1 / step_), lo = (float)kLo, top = (float)(levels_ - 1);
        lv_.resize((size_t)m);
        if (per == 1) {
            for (int c = 0; c < m; ++c) lv_[(size_t)c] = level(pw[c] * norm, lo, inv, top);
        } else {
            for (int c = 0; c < m; ++c) {
                const float* p = pw + (size_t)c * (size_t)per;
                lv_[(size_t)c] = level(*std::max_element(p, p + per) * norm, lo, inv, top);
            }
        }
        const auto u = (float)unit_;
        for (int c = 0; c < m; ++c) w_[(size_t)lv_[(size_t)c] * (size_t)cols_ + (size_t)c] += u;
        total_ += unit_;
    }
    // Multiplies the counts until now by keep (0 to 1). The next counts get a
    // larger weight instead, so this costs nothing until the weight is large.
    void decay(double keep) {
        unit_ /= std::clamp(keep, 1e-6, 1.0);
        if (unit_ < 1e9) return;
        const auto s = (float)(1 / unit_);
        for (float& v : w_) v *= s;
        total_ /= unit_;
        unit_ = 1;
    }
    void merge(const DensityGrid& o) {  // the same size, both without a decay
        for (size_t i = 0; i < w_.size() && i < o.w_.size(); ++i) w_[i] += o.w_[i];
        total_ += o.total_;
    }
    // The fractions, without the empty levels above and below (in steps of 10 dB,
    // so that the size does not change all the time).
    void image(double f0, double f1, DensityImage& o) const {
        o.cols = cols_;
        o.f0 = f0;
        o.f1 = f1;
        o.step = step_;
        o.ffts = total();
        o.peak = 0;
        const auto C = (size_t)cols_;
        // What is left of old counts after 14 time constants is not a signal.
        const auto tiny = (float)(1e-6 * unit_);
        auto empty = [&](int k) {
            const float* r = &w_[(size_t)k * C];
            return std::none_of(r, r + C, [&](float v) { return v > tiny; });
        };
        int a = 0, b = levels_;
        while (a < b && empty(a)) ++a;
        while (b > a && empty(b - 1)) --b;
        const int g = std::max(1, (int)std::lround(10 / step_));
        a = a / g * g;
        b = std::min(levels_, (b + g - 1) / g * g);
        o.db0 = kLo + a * step_;
        o.levels = total_ > 0 ? b - a : 0;
        o.frac.resize((size_t)o.levels * C);
        const auto s = (float)(total_ > 0 ? 1 / total_ : 0);
        for (size_t i = 0; i < o.frac.size(); ++i) {
            const float v = w_[(size_t)a * C + i];
            o.frac[i] = v > tiny ? v * s : 0.f;
            o.peak = std::max(o.peak, o.frac[i]);
        }
    }

private:
    static int level(float p, float lo, float inv, float top) {
        return (int)std::clamp((fastDb(p) - lo) * inv, 0.f, top);
    }
    int cols_ = 1, levels_ = 1;
    double step_ = 0.5, total_ = 0, unit_ = 1;
    std::vector<float> w_;  // levels_ * cols_
    std::vector<int> lv_;
};
