#pragma once
// The steps of the identification (AnaKind::Identify), apart so that each one
// can be tested without a file:
//   1. identifyMeasure: the band of the signal, its bursts, and the features
//      of one burst (envelope, symbol clock, levels, phases, slope, repeats);
//   2. identifyForms: the forms that fit the features, with the reasons;
//   3. identifyKnown: the known kinds of signal that have such a form at this
//      frequency (the table in identify_known.cpp).
// Each step only reads the result of the one before it. Rules, no training:
// each guess says why.
#include <string>
#include <utility>
#include <vector>

#include "dsp/analysis.h"

// The most samples that the identification uses (at the channel's rate).
inline constexpr int64_t kIdentSamples = int64_t(1) << 22;

struct IdentInput {
    double rate = 1, center = 0;  // of the samples (Hz)
    bool haveCenter = false;      // the center frequency is known: the table can use it
    // The channel filter that the samples went through (chanBw 0 = none): the
    // spectrum is corrected for it.
    double chanBw = 0, filterRate = 0;
    int taps = 0;
};

// False when cancelled. err: why there is no result.
bool identifyMeasure(const std::vector<cf>& y, const IdentInput& in, IdentRes& out, std::string& err, const CancelFn& cancelled);
// Fills out.forms (at most 4) and out.notes from out.feat.
void identifyForms(IdentRes& out);
// Fills out.matches (at most 6) from out.feat and out.forms.
void identifyKnown(IdentRes& out, bool haveCenter);
// All of them.
bool identifySignal(const std::vector<cf>& y, const IdentInput& in, IdentRes& out, std::string& err, const CancelFn& cancelled);

// The features by name, for the reports.
std::vector<std::pair<const char*, double>> identValues(const IdentFeatures& f);

// 0 at a, 1 at b, straight between them (a > b: falling).
double identGrade(double x, double a, double b);
IdentLevel identLevelOf(double score);
