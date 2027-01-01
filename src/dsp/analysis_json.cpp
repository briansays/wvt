// The analysis result as JSON (--analyze-format json, issue #121): the same
// values as the text report, for scripts. docs/MANUAL.md, "The JSON result".
#include <utility>

#include "common/json.h"
#include "dsp/analysis.h"
#include "dsp/identify.h"

namespace {

using Members = std::vector<std::pair<const char*, double>>;

// The members of "result", each one on its own line.
struct Obj {
    std::string s;
    void raw(const char* key, const std::string& json) { s += (s.empty() ? "\n    " : ",\n    ") + jsonQuote(key) + ": " + json; }
    void num(const char* key, double v) { raw(key, jsonNumber(v)); }
    void count(const char* key, int64_t v) { raw(key, std::to_string(v)); }
    void text(const char* key, const std::string& v) { raw(key, jsonQuote(v)); }
    void flag(const char* key, bool v) { raw(key, v ? "true" : "false"); }
    template <class T>
    void array(const char* key, const std::vector<T>& v) {
        std::string a = "[";
        for (size_t i = 0; i < v.size(); ++i) a += (i ? ", " : "") + jsonNumber((double)v[i]);
        raw(key, a + "]");
    }
    // An array of objects, one on a line; each(item) gives the members of one.
    template <class T, class F>
    void rows(const char* key, const std::vector<T>& v, F each) {
        std::string a = "[";
        for (size_t i = 0; i < v.size(); ++i) {
            a += i ? ",\n      {" : "\n      {";
            const Members m = each(v[i]);
            for (size_t k = 0; k < m.size(); ++k) a += (k ? ", " : "") + jsonQuote(m[k].first) + ": " + jsonNumber(m[k].second);
            a += '}';
        }
        raw(key, a + (v.empty() ? "]" : "\n    ]"));
    }
};

void histogramJson(Obj& o, const HistogramRes& h) {
    o.num("papr_1e-2_db", h.papr1e2);
    o.num("papr_1e-3_db", h.papr1e3);
    o.num("papr_1e-4_db", h.papr1e4);
    o.num("peak_db", h.peakDb);
    std::string all = "{";
    for (int q = 0; q < (int)HistQty::Count; ++q) {
        const Histogram& g = h.h[q];
        all += (q ? ",\n      " : "\n      ") + jsonQuote(histQtyName((HistQty)q)) + ": {\"low\": " + jsonNumber(g.lo) +
               ", \"high\": " + jsonNumber(g.hi) + ", \"mean\": " + jsonNumber(g.mean) + ", \"stdev\": " + jsonNumber(g.stdev) +
               ", \"counts\": [";
        for (size_t i = 0; i < g.counts.size(); ++i) all += (i ? ", " : "") + jsonNumber(g.counts[i]);
        all += "]}";
    }
    o.raw("histograms", all + "\n    }");
    o.array("ccdf_db", h.ccdfDb);
    o.array("ccdf_probability", h.ccdfProb);
}

}  // namespace

std::string analysisReportJson(const AnaRes& r) {
    // A template search that found no template has its own error.
    const std::string& err = r.err.empty() && r.req.kind == AnaKind::Correlation ? r.corr.err : r.err;
    std::string s = "{\n  \"wvt_analysis\": 1,\n  \"kind\": " + jsonQuote(anaKindName(r.req.kind));
    if (!err.empty()) return s + ",\n  \"error\": " + jsonQuote(err) + "\n}\n";
    s += ",\n  \"rate_sps\": " + jsonNumber(r.rate) + ",\n  \"center_hz\": " + jsonNumber(r.center) + ",\n  \"start_s\": " +
         jsonNumber(r.t0) + ",\n  \"samples\": " + std::to_string(r.used) + ",\n  \"region_samples\": " + std::to_string(r.wanted);

    Obj o;
    switch (r.req.kind) {
        case AnaKind::Measure: {
            const MeasureRes& m = r.measure;
            o.num("mean_power_dbfs", m.meanDb);
            o.num("peak_power_dbfs", m.peakDb);
            o.num("papr_db", m.paprDb);
            o.num("dc_i", m.dcI);
            o.num("dc_q", m.dcQ);
            o.num("dc_power_dbc", m.dcDb);
            o.num("iq_gain_imbalance_db", m.gainImbDb);
            o.num("iq_phase_imbalance_deg", m.phaseImbDeg);
            o.num("carrier_hz", m.carrierHz);
            o.num("centroid_hz", m.centroidHz);
            o.num("obw99_hz", m.obwHz);
            o.num("obw99_low_hz", m.obwLo);
            o.num("obw99_high_hz", m.obwHi);
            o.num("bw26_hz", m.bw26Hz);
            o.num("noise_floor_dbfs_bin", m.noiseDb);
            o.num("snr_obw_db", m.snrDb);
            o.num("rbw_hz", m.rbwHz);
            break;
        }
        case AnaKind::Spectrum: {
            const SpectrumRes& p = r.spectrum;
            o.num("rbw_hz", p.rbwHz);
            o.count("averages", p.averages);
            o.num("total_dbfs", p.totalDb);
            if (r.req.spectrum.band) {
                o.num("band_dbfs", p.bandDb);
                o.num("acpr_low_dbc", p.acprLoDb);
                o.num("acpr_high_dbc", p.acprHiDb);
            }
            o.array("freq_hz", p.f);
            o.array("avg_dbfs", p.avgDb);
            o.array("max_dbfs", p.maxDb);
            o.array("min_dbfs", p.minDb);
            if (p.density.cols > 0) {
                o.num("density_step_db", p.density.step);
                o.rows("density", densityCells(p.density), [](const DensityCell& c) {
                    return Members{{"freq_hz", c.f}, {"dbfs", c.db}, {"fraction", c.frac}};
                });
            }
            break;
        }
        case AnaKind::Histogram: histogramJson(o, r.hist); break;
        case AnaKind::Constellation: {
            const ConstellationRes& c = r.cons;
            o.num("removed_offset_hz", c.removedHz);
            o.num("scale", c.scale);
            o.num("rms", c.rmsMag);
            o.num("mag_stdev", c.magStdev);
            o.array("i", c.xs);
            o.array("q", c.ys);
            break;
        }
        case AnaKind::Pulses: {
            const PulseRes& p = r.pulse;
            o.flag("truncated", p.truncated);
            o.num("noise_dbfs", p.noiseDb);
            o.num("threshold_dbfs", p.thresholdDb);
            o.num("mean_width_s", p.meanWidth);
            o.num("mean_pri_s", p.meanPri);
            o.num("duty", p.dutyCycle);
            o.array("pri_groups_s", p.priGroups);
            o.rows("pulses", p.pulses, [](const Pulse& u) {
                return Members{{"toa_s", u.toa},          {"width_s", u.width},   {"pri_s", u.pri},
                               {"peak_dbfs", u.peakDb},   {"mean_dbfs", u.meanDb}, {"freq_hz", u.freqHz},
                               {"chirp_hz_per_s", u.chirpHzPerS}, {"rise_s", u.rise}, {"fall_s", u.fall}};
            });
            break;
        }
        case AnaKind::Correlation: {
            const CorrelationRes& c = r.corr;
            if (c.search) {
                o.num("template_s", c.tmplLen);
                o.flag("truncated", c.truncated);
                o.rows("hits", c.peaks, [](const CorrPeak& p) { return Members{{"time_s", p.x}, {"score", p.v}}; });
            } else {
                o.rows("peaks", c.peaks, [](const CorrPeak& p) { return Members{{"lag_s", p.x}, {"correlation", p.v}}; });
            }
            break;
        }
        case AnaKind::Symbols: {
            const SymbolRes& y = r.sym;
            o.num("estimated_rate_hz", y.estRate);
            o.num("estimated_t0_s", y.estT0);
            o.num("line_snr_db", y.lineSnrDb);
            o.num("rate_hz", y.rate);
            o.num("t0_s", y.t0);
            o.num("xn_peak_hz", y.powPeakHz);
            o.num("xn_carrier_hz", y.powCarrierHz);
            o.num("xn_peak_db", y.powPeakDb);
            o.array("symbol_time_s", y.symT);
            o.array("symbol_value", y.symV);
            break;
        }
        case AnaKind::Cyclo: {
            const CycloRes& c = r.cyclo;
            o.count("np", c.np);
            o.count("p", c.p);
            o.count("l", c.l);
            o.rows("peaks", c.peaks, [](const CorrPeak& p) { return Members{{"alpha_hz", p.x}, {"db", p.v}}; });
            break;
        }
        case AnaKind::Demod: {
            const DigitalRes& d = r.digital;
            o.text("mode", demodModeName((DemodMode)r.req.digital.mode));
            o.num("rate_hz", d.rate);
            o.num("carrier_hz", d.carrierHz);
            o.num("threshold", d.threshold);
            o.count("symbols", (int64_t)d.symT.size());
            o.count("bits_per_symbol", d.bitsPerSymbol);
            o.flag("truncated", d.truncated);
            std::string bits;
            bits.reserve(d.bits.size());
            for (uint8_t b : d.bits) bits += (char)('0' + b);
            const SymbolError& e = d.error;
            if (!e.evm.empty()) {
                o.num("evm_rms_pct", 100 * e.evmRms);
                o.num("evm_rms_db", e.evmDb());
                o.num("evm_peak_pct", 100 * e.evmPeak);
                o.num("evm_peak_s", d.symT[e.peakAt]);
                o.num("magnitude_error_rms_pct", 100 * e.magRms);
                o.num("phase_error_rms_deg", e.phRms * 180 / M_PI);
                o.flag("evm_unsure", e.unsure);
            }
            o.rows("repeats", d.periods, [](const BitPeriod& b) { return Members{{"bits", b.len}, {"score", b.score}}; });
            o.text("bits", bits);
            if (r.req.digital.table) {
                o.array("time_s", d.symT);
                if (e.evm.empty()) {
                    o.array("value", d.soft);
                } else {
                    auto scaled = [](const std::vector<float>& v, double s) {
                        std::vector<double> out(v.begin(), v.end());
                        for (double& x : out) x *= s;
                        return out;
                    };
                    o.array("i", d.soft);
                    o.array("q", d.softQ);
                    o.array("evm_pct", scaled(e.evm, 100));
                    o.array("magnitude_error_pct", scaled(e.mag, 100));
                    o.array("phase_error_deg", scaled(e.ph, 180 / M_PI));
                }
            }
            break;
        }
        case AnaKind::RangeDoppler: {
            const RangeDopplerRes& d = r.rdop;
            o.count("pulses", d.pulses);
            o.count("pulses_found", d.pulsesFound);
            o.num("pri_s", d.pri);
            o.num("prf_hz", d.prf);
            o.num("first_pulse_s", d.firstPulse);
            o.text("reference", rdRefName((RdRef)r.req.rdop.reference));
            o.num("reference_s", d.refLen);
            o.num("delay_lo_s", d.delayLo);
            o.num("delay_hi_s", d.delayHi);
            o.num("doppler_step_hz", d.dopplerStep);
            o.num("unambiguous_range_m", d.rangeOf(d.pri));
            o.num("unambiguous_doppler_hz", d.prf / 2);
            o.num("unambiguous_speed_mps", d.speedOf(d.prf / 2));
            o.num("peak_db", d.peakDb);
            o.num("floor_db", d.floorDb);
            if (!d.warn.empty()) o.text("warning", d.warn);
            o.rows("points", d.points, [](const RdPoint& q) {
                return Members{{"delay_s", q.delayS}, {"range_m", q.rangeM}, {"doppler_hz", q.dopplerHz},
                               {"speed_mps", q.speedMps}, {"db", q.db}};
            });
            break;
        }
        case AnaKind::PhaseNoise: {
            const PhaseNoiseRes& p = r.phase;
            o.num("carrier_hz", p.carrierHz);
            o.num("drift_hz_per_s", p.driftHzS);
            o.num("offset_from_hz", p.fLo);
            o.num("offset_to_hz", p.fHi);
            o.num("integrated_from_hz", p.intLo);
            o.num("integrated_to_hz", p.intHi);
            o.num("phase_error_rms_deg", p.rmsRad * 180 / M_PI);
            o.num("jitter_rms_s", p.jitterS);
            o.text("warning", p.warn);
            o.array("offset_hz", p.f);
            o.array("dbc_per_hz", p.l);
            o.rows("decades", p.decades, [](const PhaseSpur& d) { return Members{{"offset_hz", d.f}, {"dbc_per_hz", d.dbc}}; });
            o.rows("spurs", p.spurs, [](const PhaseSpur& d) { return Members{{"offset_hz", d.f}, {"dbc", d.dbc}}; });
            break;
        }
        case AnaKind::Detect: {
            const DetectRes& d = r.detect;
            o.flag("truncated", d.truncated);
            o.num("noise_dbfs_bin", d.noiseDb);
            o.num("threshold_dbfs_bin", d.thresholdDb);
            o.num("rbw_hz", d.rbwHz);
            o.num("row_s", d.rowS);
            o.count("ffts_per_row", d.fftsPerRow);
            o.rows("signals", d.sig, [](const Detection& u) {
                return Members{{"start_s", u.t0},       {"stop_s", u.t1},        {"duration_s", u.duration()},
                               {"center_hz", u.fCenter}, {"low_hz", u.fLo},       {"high_hz", u.fHi},
                               {"bandwidth_hz", u.bw()}, {"power_dbfs", u.powerDb}, {"peak_dbfs_bin", u.peakDb},
                               {"snr_db", u.snrDb}};
            });
            break;
        }
        case AnaKind::Identify: {
            const IdentRes& d = r.ident;
            for (const auto& [key, v] : identValues(d.feat)) o.num(key, v);
            auto list = [](const std::vector<std::string>& v) {
                std::string a = "[";
                for (size_t i = 0; i < v.size(); ++i) a += (i ? ", " : "") + jsonQuote(v[i]);
                return a + "]";
            };
            std::string a = "[";
            for (size_t i = 0; i < d.forms.size(); ++i) {
                const IdentGuess& g = d.forms[i];
                a += std::string(i ? "," : "") + "\n      {\"form\": " + jsonQuote(identFormKey(g.form)) + ", \"text\": " +
                     jsonQuote(g.text) + ", \"confidence\": " + jsonQuote(identLevelName(g.level)) + ", \"score\": " +
                     jsonNumber(g.score) + ", \"reasons\": " + list(g.why) + "}";
            }
            o.raw("forms", a + (d.forms.empty() ? "]" : "\n    ]"));
            a = "[";
            for (size_t i = 0; i < d.matches.size(); ++i) {
                const IdentMatch& m = d.matches[i];
                a += std::string(i ? "," : "") + "\n      {\"name\": " + jsonQuote(m.name) + ", \"where\": " + jsonQuote(m.where) +
                     ", \"confidence\": " + jsonQuote(identLevelName(m.level)) + ", \"score\": " + jsonNumber(m.score) +
                     ", \"reasons\": " + list(m.why) + "}";
            }
            o.raw("matches", a + (d.matches.empty() ? "]" : "\n    ]"));
            o.raw("notes", list(d.notes));
            break;
        }
        default: break;
    }
    return s + ",\n  \"result\": {" + o.s + "\n  }\n}\n";
}
