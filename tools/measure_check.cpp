// Point measurement self-test (issue #80): the nearest sample, the snap to
// the top or the bottom of a pulse, the rules for which differences apply,
// and the plot names in session files. Also the band of the strongest signal
// in a spectrum (issue #142).
#include <cmath>
#include <cstdio>
#include <string>
#include <vector>

#include "dsp/measure.h"

namespace {
int failures = 0;

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}
}  // namespace

int main() {
    printf("nearest sample\n");
    const std::vector<double> xs = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9};
    check(nearestIndex({}, 1) == -1, "no samples: -1");
    check(nearestIndex(xs, NAN) == -1, "NaN: -1");
    check(nearestIndex(xs, 3.4) == 3 && nearestIndex(xs, 3.6) == 4, "3.4 -> 3, 3.6 -> 4");
    check(nearestIndex(xs, 3.5) == 3, "half way: the earlier sample");
    check(nearestIndex(xs, -5) == 0 && nearestIndex(xs, 50) == 9, "before / after the data: the first / last");

    printf("snap\n");
    // A pulse: low 0, high 1 from x = 3 to 6, a peak of 1.2 at x = 5.
    const std::vector<double> ys = {0, 0, 0.5, 1, 1, 1.2, 1, 0, 0, 0};
    check(snapIndex(xs, ys, 4, 2, 1.3) == 5, "a click above the pulse: its peak");
    check(snapIndex(xs, ys, 2, 2, 0) == 0, "a click below, near the edge: the low level");
    check(snapIndex(xs, ys, 2, 2, 0.5) == 2, "a click on the edge: stays on the edge");
    check(snapIndex(xs, ys, 2, 0, 1.3) == 2, "no window: the nearest sample");
    check(snapIndex(xs, ys, 2, 2, NAN) == 2, "no pointer value: the nearest sample");
    std::vector<double> gaps = ys;
    gaps[5] = NAN;  // squelched
    check(snapIndex(xs, gaps, 4, 2, 1.3) == 4, "a blanked sample is not a peak: stays on the plateau");
    const std::vector<double> flat = {0, 0, 1.01, 1, 1, 1, 1.005, 1, 0, 0};  // a flat top with noise
    check(snapIndex(xs, flat, 4, 2, 1.2, 0.1) == 4, "noise on a flat top: the marker stays (min gain)");
    check(snapIndex(xs, flat, 4, 2, 1.2) == 2, "... and moves to the noise peak without one");
    check(snapIndex(xs, ys, 4, 2, 1.3, 0.1) == 5, "a real peak is still taken with a min gain");
    check(snapIndex(xs, std::vector<double>(ys.begin(), ys.begin() + 4), 8, 2, 0) == 3,
          "fewer y than x: only the samples with both");

    printf("differences\n");
    check(measHasTime(MeasPlot::AM) && measHasTime(MeasPlot::Waterfall) && !measHasTime(MeasPlot::Spectrum),
          "time: time plots and the waterfall");
    check(measHasFreq(MeasPlot::Spectrum) && measHasFreq(MeasPlot::Waterfall) && !measHasFreq(MeasPlot::FM),
          "frequency: the spectrum and the waterfall");
    check(measSameValue(MeasPlot::I, MeasPlot::Q) && measSameValue(MeasPlot::FM, MeasPlot::FM),
          "I with Q, FM with FM: a value difference");
    check(!measSameValue(MeasPlot::AM, MeasPlot::FM) && !measSameValue(MeasPlot::Waterfall, MeasPlot::Spectrum) &&
              !measSameValue(MeasPlot::None, MeasPlot::None),
          "AM with FM, waterfall with spectrum, none: no value difference");

    printf("names\n");
    bool names = true;
    for (MeasPlot p : {MeasPlot::Waterfall, MeasPlot::Spectrum, MeasPlot::I, MeasPlot::Q, MeasPlot::AM, MeasPlot::FM,
                       MeasPlot::PM})
        names = names && measPlotFromName(measPlotName(p)) == p;
    check(names, "every plot name reads back");
    check(measPlotFromName("") == MeasPlot::None && measPlotFromName("xyz") == MeasPlot::None, "unknown: none");

    printf("band of the strongest signal\n");
    // 1001 bins, 1 kHz apart, centered on 100 MHz; the noise is at -100 dB, +/-1 dB.
    constexpr double kFc = 100e6, kBin = 1e3;
    std::vector<double> f(1001), noise(1001);
    for (size_t i = 0; i < f.size(); ++i) {
        f[i] = kFc + ((double)i - 500) * kBin;
        noise[i] = -100 + std::sin(2.4 * (double)i);
    }
    // Bins a to b (from the center bin) at the level db.
    auto put = [](std::vector<double>& s, int a, int b, double db) {
        for (int i = a; i <= b; ++i) s[(size_t)(i + 500)] = db;
    };
    auto all = [&](const std::vector<double>& s) { return peakBand(f, s, f.front(), f.back()); };
    auto band = [&](const PeakBand& b, int lo, int hi, int tol = 0) {  // bins lo to hi
        return b.found && b.signal && std::fabs(b.lo - (kFc + (lo - 0.5) * kBin)) < (tol + 0.01) * kBin &&
               std::fabs(b.hi - (kFc + (hi + 0.5) * kBin)) < (tol + 0.01) * kBin;
    };
    {
        std::vector<double> s = noise;
        put(s, 200, 200, -20);
        const PeakBand b = all(s);
        check(band(b, 200, 200) && b.peakHz == kFc + 200e3, "a tone: one bin");
        put(s, 199, 201, -30);
        put(s, 200, 200, -20);
        put(s, 150, 198, -70);
        put(s, 202, 250, -70);
        check(band(all(s), 199, 201), "a tone with skirts 50 dB down: the skirts are not in the band");
    }
    {
        std::vector<double> s = noise;
        put(s, -150, 50, -40);
        put(s, 40, 40, -39);
        const PeakBand b = all(s);
        check(band(b, -150, 50, 1) && b.peakHz == kFc + 40e3, "a flat band with its peak at one side: the full band");
        check(std::fabs(b.center() - (kFc - 50e3)) < 1.01 * kBin, "... and its middle, not the peak");
        check(band(peakBand(f, s, kFc - 20e3, kFc + 20e3), -150, 50, 1), "a view inside the band: the full band");
        const PeakBand out = peakBand(f, s, kFc + 200e3, kFc + 300e3);
        check(out.found && !out.signal && out.peakHz >= kFc + 200e3 && out.peakHz <= kFc + 300e3,
              "a view of noise next to it: a peak in the view, no signal");
    }
    {
        std::vector<double> s = noise;
        put(s, -24, -16, -40);
        put(s, 16, 24, -39);
        check(!band(all(s), -24, 24), "two tones far apart for their width: two signals");
        put(s, -15, 15, -75);  // the keying between the tones
        check(band(all(s), -24, 24), "FSK: both tones and what is between them");
        s = noise;
        put(s, -10, -5, -40);
        put(s, -1, 4, -40);
        check(band(all(s), -10, 4), "a gap of 3 bins is in the signal");
    }
    {
        std::vector<double> s = noise;
        put(s, -30, 30, -40);
        put(s, 60, 120, -46);
        check(band(all(s), -30, 30), "a neighbor half a width away is not in the band");
        check(band(peakBand(f, s, kFc + 50e3, kFc + 130e3), 60, 120), "... and is found when only it is in the view");
    }
    {
        std::vector<double> s = noise;
        put(s, -500, -480, -40);
        check(band(all(s), -500, -480), "a band at the start of the spectrum");
        s = noise;
        put(s, 480, 500, -40);
        check(band(all(s), 480, 500), "a band at the end of the spectrum");
    }
    {
        const PeakBand b = all(noise);
        check(b.found && !b.signal, "noise only: a peak, no signal");
        const PeakBand flat = all(std::vector<double>(f.size(), -50));
        check(flat.found && !flat.signal, "a flat spectrum: no signal");
        std::vector<double> s = noise;
        put(s, -50, 50, -40);
        s[500] = NAN;
        s[510] = INFINITY;
        s[900] = -INFINITY;
        check(band(all(s), -50, 50), "values that are not finite are skipped");
        check(!all(std::vector<double>(f.size(), NAN)).found && !peakBand({}, {}, 0, 1).found, "no values: nothing found");
        check(!peakBand(f, noise, kFc + 1e9, kFc + 2e9).found, "a view off the spectrum: nothing found");
        const PeakBand one = peakBand({1.0}, {-20.0}, 0, 2);
        check(one.found && !one.signal && one.peakHz == 1.0, "one bin: a peak, no signal");
    }

    printf("%s\n", failures ? "FAILED" : "all passed");
    return failures ? 1 : 0;
}
