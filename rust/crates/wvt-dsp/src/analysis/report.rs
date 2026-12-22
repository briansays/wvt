//! The result as text (--analyze --analyze-out: a header of "# " lines and CSV rows)
//! and as JSON (--analyze-format json, issue #121): the same values, numbers at full
//! precision, null for a value that is not known. docs/MANUAL.md, "The JSON result".
use wvt_common::json;
use wvt_common::num::{fmt_f, fmt_g};

use super::*;
use crate::engine::madd64;

/// Adds a line to the text.
macro_rules! line {
    ($s:expr, $($a:tt)*) => {{
        $s.push_str(&format!($($a)*));
        $s.push('\n');
    }};
}
use fmt_f as f;
use fmt_g as g;

/// One value of a table: its JSON key, the value, and its text in the CSV rows.
type Cell = (&'static str, f64, String);
fn csv(row: &[Cell]) -> String {
    row.iter().map(|c| c.2.as_str()).collect::<Vec<_>>().join(",")
}
fn values(row: &[Cell]) -> Vec<(&'static str, f64)> {
    row.iter().map(|c| (c.0, c.1)).collect()
}
fn pulse_row(u: &Pulse) -> [Cell; 9] {
    [
        ("toa_s", u.toa, f(u.toa, 9)),
        ("width_s", u.width, g(u.width, 9)),
        ("pri_s", u.pri, g(u.pri, 9)),
        ("peak_dbfs", u.peak_db, f(u.peak_db, 3)),
        ("mean_dbfs", u.mean_db, f(u.mean_db, 3)),
        ("freq_hz", u.freq_hz, f(u.freq_hz, 3)),
        ("chirp_hz_per_s", u.chirp, g(u.chirp, 6)),
        ("rise_s", u.rise, g(u.rise, 6)),
        ("fall_s", u.fall, g(u.fall, 6)),
    ]
}
fn signal_row(u: &Detection) -> [Cell; 10] {
    [
        ("start_s", u.t0, f(u.t0, 9)),
        ("stop_s", u.t1, f(u.t1, 9)),
        ("duration_s", u.duration(), g(u.duration(), 9)),
        ("center_hz", u.f_center, f(u.f_center, 3)),
        ("low_hz", u.f_lo, f(u.f_lo, 3)),
        ("high_hz", u.f_hi, f(u.f_hi, 3)),
        ("bandwidth_hz", u.bw(), f(u.bw(), 3)),
        ("power_dbfs", u.power_db, f(u.power_db, 3)),
        ("peak_dbfs_bin", u.peak_db, f(u.peak_db, 3)),
        ("snr_db", u.snr_db, f(u.snr_db, 3)),
    ]
}
fn point_row(p: &RdPoint) -> [Cell; 5] {
    [
        ("delay_s", p.delay_s, g(p.delay_s, 9)),
        ("range_m", p.range_m, f(p.range_m, 4)),
        ("doppler_hz", p.doppler_hz, f(p.doppler_hz, 4)),
        ("speed_mps", p.speed_mps, f(p.speed_mps, 4)),
        ("db", p.db, f(p.db, 3)),
    ]
}
/// The names of the measurements in the text, their units and digits, and the JSON keys.
fn measurements(m: &MeasureRes) -> [(&'static str, String, &'static str, &'static str, f64); 17] {
    let fixed = |name, digits, unit, key, v| (name, f(v, digits), unit, key, v);
    let short = |name, unit, key, v| (name, g(v, 6), unit, key, v);
    [
        fixed("mean_power", 3, "dBFS", "mean_power_dbfs", m.mean_db),
        fixed("peak_power", 3, "dBFS", "peak_power_dbfs", m.peak_db),
        fixed("papr", 3, "dB", "papr_db", m.papr_db),
        short("dc_i", "FS", "dc_i", m.dc_i),
        short("dc_q", "FS", "dc_q", m.dc_q),
        fixed("dc_power", 3, "dBc", "dc_power_dbc", m.dc_db),
        fixed("iq_gain_imbalance", 4, "dB", "iq_gain_imbalance_db", m.gain_imb_db),
        fixed("iq_phase_imbalance", 4, "deg", "iq_phase_imbalance_deg", m.phase_imb_deg),
        fixed("carrier", 6, "Hz", "carrier_hz", m.carrier_hz),
        fixed("centroid", 6, "Hz", "centroid_hz", m.centroid_hz),
        fixed("obw99", 6, "Hz", "obw99_hz", m.obw_hz()),
        fixed("obw99_low", 6, "Hz", "obw99_low_hz", m.obw.0),
        fixed("obw99_high", 6, "Hz", "obw99_high_hz", m.obw.1),
        fixed("bw26", 6, "Hz", "bw26_hz", m.bw26_hz()),
        fixed("noise_floor_bin", 3, "dBFS", "noise_floor_dbfs_bin", m.noise_db),
        fixed("snr_obw", 3, "dB", "snr_obw_db", m.snr_db),
        fixed("rbw", 6, "Hz", "rbw_hz", m.rbw_hz),
    ]
}
fn bit_text(bits: &[u8]) -> String {
    bits.iter().map(|b| char::from(b'0' + b)).collect()
}
fn truncated(t: bool) -> &'static str {
    if t {
        " (truncated)"
    } else {
        ""
    }
}

impl AnaRes {
    /// The result as text.
    pub fn report(&self) -> String {
        let mut s = format!("# wvt analysis: {}\n", self.req.kind.name());
        let o = match &self.out {
            Ok(o) => o,
            Err(e) => {
                line!(s, "# error: {e}");
                return s;
            }
        };
        let (rate, center, t0) = (g(self.rate, 10), g(self.center, 10), g(self.t0, 10));
        line!(s, "# rate_sps={rate} center_hz={center} start_s={t0} samples={} of {}", self.used, self.wanted);
        match o {
            Output::Measure(m) => {
                line!(s, "quantity,value,unit");
                for (name, value, unit, ..) in measurements(m) {
                    line!(s, "{name},{value},{unit}");
                }
            }
            Output::Spectrum(p) => spectrum_text(&mut s, p),
            Output::Histogram(h) => {
                let [a, b, c] = h.papr.map(|v| f(v, 3));
                line!(s, "# papr_1e-2_db={a} papr_1e-3_db={b} papr_1e-4_db={c} peak_db={}", f(h.peak_db, 3));
                line!(s, "quantity,bin_center,count");
                for (q, h) in HistQty::ALL.iter().zip(&h.h) {
                    let w = (h.hi - h.lo) / h.counts.len().max(1) as f64;
                    for (i, &n) in h.counts.iter().enumerate() {
                        line!(s, "{},{},{}", q.name(), g(madd64(i as f64 + 0.5, w, h.lo), 6), f(n, 0));
                    }
                }
                for (&x, &p) in h.ccdf_db.iter().zip(&h.ccdf_prob) {
                    line!(s, "ccdf,{},{}", f(x, 3), g(p, 6));
                }
            }
            Output::Constellation(c) => {
                let (scale, rms, dev) = (g(c.scale, 6), g(c.rms, 6), g(c.mag_stdev, 6));
                line!(s, "# removed_offset_hz={} scale={scale} rms={rms} mag_stdev={dev}", f(c.removed_hz, 6));
                line!(s, "i,q");
                for (&i, &q) in c.i.iter().zip(&c.q) {
                    line!(s, "{},{}", g(i, 6), g(q, 6));
                }
            }
            Output::Pulses(p) => {
                line!(
                    s,
                    "# pulses={}{} noise_dbfs={} threshold_dbfs={} mean_width_s={} mean_pri_s={} duty={}",
                    p.pulses.len(),
                    truncated(p.truncated),
                    f(p.noise_db, 2),
                    f(p.threshold_db, 2),
                    g(p.mean_width, 9),
                    g(p.mean_pri, 9),
                    g(p.duty, 6)
                );
                let groups: Vec<String> = p.pri_groups.iter().map(|&v| g(v, 9)).collect();
                line!(s, "# pri_groups_s={}", groups.join(" "));
                line!(s, "toa_s,width_s,pri_s,peak_dbfs,mean_dbfs,freq_hz,chirp_hz_per_s,rise_s,fall_s");
                p.pulses.iter().for_each(|u| line!(s, "{}", csv(&pulse_row(u))));
            }
            Output::Autocorrelation(a) => {
                line!(s, "lag_s,correlation");
                a.peaks.iter().for_each(|p| line!(s, "{},{}", f(p.x, 9), f(p.v, 4)));
            }
            Output::Search(Err(e)) => line!(s, "# error: {e}"),
            Output::Search(Ok(r)) => {
                line!(s, "# template_s={} hits={}{}", g(r.template_s, 9), r.hits.len(), truncated(r.truncated));
                line!(s, "time_s,score");
                r.hits.iter().for_each(|p| line!(s, "{},{}", f(p.x, 9), f(p.v, 4)));
            }
            Output::Symbols(y) => {
                let (rate, t0) = (f(y.est_rate, 6), f(y.est_t0, 9));
                line!(s, "# estimated_rate_hz={rate} estimated_t0_s={t0} line_snr_db={}", f(y.line_snr_db, 2));
                line!(
                    s,
                    "# rate_hz={} t0_s={} xN_peak_hz={} xN_carrier_hz={} xN_peak_db={}",
                    f(y.rate, 6),
                    f(y.t0, 9),
                    f(y.power.hz, 6),
                    f(y.power_carrier_hz, 6),
                    f(y.power.db, 2)
                );
                line!(s, "time_s,value");
                for (&t, &v) in y.sym_t.iter().zip(&y.sym_v) {
                    line!(s, "{},{}", f(t, 9), g(v, 6));
                }
            }
            Output::Cyclo(c) => {
                line!(s, "# np={} p={} l={} samples={}", c.np, c.p, c.l, c.samples);
                line!(s, "alpha_hz,db");
                c.peaks.iter().for_each(|p| line!(s, "{},{}", f(p.x, 6), f(p.v, 3)));
            }
            Output::Demod(d) => self.demod_text(&mut s, d),
            Output::RangeDoppler(d) => self.range_doppler_text(&mut s, d),
            Output::PhaseNoise(p) => {
                let (lo, hi) = (g(p.range.0, 6), g(p.range.1, 6));
                let (carrier, drift) = (f(p.carrier_hz, 6), g(p.drift, 6));
                line!(s, "# carrier_hz={carrier} drift_hz_per_s={drift} offset_from_hz={lo} offset_to_hz={hi}");
                line!(
                    s,
                    "# integrated_from_hz={} integrated_to_hz={} phase_error_rms_deg={} jitter_rms_s={}",
                    g(p.integrated.0, 6),
                    g(p.integrated.1, 6),
                    g(p.rms_rad * 180.0 / std::f64::consts::PI, 6),
                    g(p.jitter_s, 6)
                );
                if !p.warn.is_empty() {
                    line!(s, "# warning: {}", p.warn);
                }
                p.decades.iter().for_each(|d| line!(s, "# decade_hz={} dbc_per_hz={}", g(d.f, 6), f(d.dbc, 3)));
                line!(s, "offset_hz,dbc_per_hz");
                p.f.iter().zip(&p.l).for_each(|(&x, &l)| line!(s, "{},{}", g(x, 6), f(l, 3)));
                line!(s, "spur_offset_hz,dbc");
                p.spurs.iter().for_each(|d| line!(s, "{},{}", f(d.f, 6), f(d.dbc, 3)));
            }
            Output::Detect(d) => {
                line!(
                    s,
                    "# signals={}{} noise_dbfs_bin={} threshold_dbfs_bin={} rbw_hz={} row_s={} ffts_per_row={}",
                    d.signals.len(),
                    truncated(d.truncated),
                    f(d.noise_db, 2),
                    f(d.threshold_db, 2),
                    g(d.rbw_hz, 6),
                    g(d.row_s, 9),
                    d.layout.ffts_per_row
                );
                line!(
                    s,
                    "start_s,stop_s,duration_s,center_hz,low_hz,high_hz,bandwidth_hz,power_dbfs,peak_dbfs_bin,snr_db"
                );
                d.signals.iter().for_each(|u| line!(s, "{}", csv(&signal_row(u))));
            }
        }
        s
    }

    fn demod_text(&self, s: &mut String, d: &DigitalRes) {
        line!(
            s,
            "# mode={} rate_hz={} carrier_hz={} threshold={} symbols={} bits={}{}",
            self.req.digital.mode.name(),
            f(d.rate, 6),
            f(d.carrier_hz, 6),
            g(d.threshold, 6),
            d.sym_t.len(),
            d.bits.len(),
            truncated(d.truncated)
        );
        if let Some(e) = &d.error {
            line!(
                s,
                "# evm_rms_pct={} evm_rms_db={} evm_peak_pct={} evm_peak_s={} magnitude_error_rms_pct={} \
                 phase_error_rms_deg={}{}",
                f(100.0 * e.evm_rms, 4),
                f(e.evm_db(), 3),
                f(100.0 * e.evm_peak, 4),
                f(d.sym_t[e.peak_at], 9),
                f(100.0 * e.mag_rms, 4),
                f(e.ph_rms * 180.0 / std::f64::consts::PI, 4),
                if e.unsure { " (unsure: many symbol decisions can be wrong)" } else { "" }
            );
        }
        if !d.periods.is_empty() {
            let each = d.periods.iter().map(|b| format!(" {}:{}%", b.len, f(100.0 * b.score, 1)));
            line!(s, "# repeats (bits:score){}", each.collect::<String>());
        }
        d.bits.chunks(64).for_each(|b| line!(s, "{}", bit_text(b)));
        if !self.req.digital.table {
            return;
        }
        let Some(e) = &d.error else {
            line!(s, "time_s,value");
            d.sym_t.iter().zip(&d.soft).for_each(|(&t, &v)| line!(s, "{},{}", f(t, 9), g(v.into(), 6)));
            return;
        };
        line!(s, "time_s,i,q,evm_pct,magnitude_error_pct,phase_error_deg");
        for (k, &t) in d.sym_t.iter().enumerate() {
            line!(
                s,
                "{},{},{},{},{},{}",
                f(t, 9),
                g(d.soft[k].into(), 6),
                g(d.soft_q[k].into(), 6),
                // In single precision, as in C++.
                f((100.0 * e.evm[k]).into(), 4),
                f((100.0 * e.mag[k]).into(), 4),
                f(f64::from(e.ph[k] * 180.0) / std::f64::consts::PI, 4)
            );
        }
    }

    fn range_doppler_text(&self, s: &mut String, d: &RangeDopplerRes) {
        line!(
            s,
            "# pulses={} of {} pri_s={} prf_hz={} first_pulse_s={} reference={} reference_s={}",
            d.pulses,
            d.pulses_found,
            g(d.pri, 9),
            f(d.prf, 6),
            f(d.first_pulse, 9),
            self.req.rdop.reference.name(),
            g(d.ref_len, 9)
        );
        line!(
            s,
            "# delays_s={}:{} doppler_step_hz={} unambiguous_range_m={} unambiguous_doppler_hz={} \
             unambiguous_speed_mps={}",
            g(d.delays.0, 9),
            g(d.delays.1, 9),
            g(d.doppler_step, 6),
            g(d.range_of(d.pri), 6),
            g(d.prf / 2.0, 6),
            g(d.speed_of(d.prf / 2.0), 6)
        );
        line!(s, "# peak_db={} floor_db={} points={}", f(d.peak_db, 3), f(d.floor_db, 3), d.points.len());
        if !d.warn.is_empty() {
            line!(s, "# warning: {}", d.warn);
        }
        line!(s, "delay_s,range_m,doppler_hz,speed_mps,db");
        d.points.iter().for_each(|p| line!(s, "{}", csv(&point_row(p))));
    }

    /// The result as JSON.
    pub fn report_json(&self) -> String {
        let quote = |t: &str| json::quote(t).to_string();
        let mut s = format!("{{\n  \"wvt_analysis\": 1,\n  \"kind\": {}", quote(self.req.kind.name()));
        let out = match &self.out {
            Err(e) | Ok(Output::Search(Err(e))) => {
                line!(s, ",\n  \"error\": {}\n}}", quote(e));
                return s;
            }
            Ok(out) => out,
        };
        let (rate, center, t0) = (json::number(self.rate), json::number(self.center), json::number(self.t0));
        s += &format!(",\n  \"rate_sps\": {rate},\n  \"center_hz\": {center},\n  \"start_s\": {t0}");
        s += &format!(",\n  \"samples\": {},\n  \"region_samples\": {}", self.used, self.wanted);
        let mut o = Obj::default();
        self.members(out, &mut o);
        s + ",\n  \"result\": {" + &o.0 + "\n  }\n}\n"
    }

    fn members(&self, out: &Output, o: &mut Obj) {
        match out {
            Output::Measure(m) => measurements(m).into_iter().for_each(|(.., key, v)| o.num(key, v)),
            Output::Spectrum(p) => {
                o.num("rbw_hz", p.rbw_hz);
                o.raw("averages", p.averages);
                o.num("total_dbfs", p.total_db);
                if let Some(b) = &p.band {
                    o.nums(&[("band_dbfs", b.db), ("acpr_low_dbc", b.acpr_lo_db), ("acpr_high_dbc", b.acpr_hi_db)]);
                }
                o.array("freq_hz", &p.f);
                o.array("avg_dbfs", &p.avg_db);
                o.array("max_dbfs", &p.max_db);
                o.array("min_dbfs", &p.min_db);
                if let Some(d) = &p.density {
                    o.num("density_step_db", d.step);
                    o.rows("density", &density_cells(d), |c| {
                        vec![("freq_hz", c.f), ("dbfs", c.db), ("fraction", c.frac)]
                    });
                }
            }
            Output::Histogram(h) => {
                let [a, b, c] = h.papr;
                o.nums(&[("papr_1e-2_db", a), ("papr_1e-3_db", b), ("papr_1e-4_db", c), ("peak_db", h.peak_db)]);
                let one = |(q, h): (&HistQty, &Histogram)| {
                    let [lo, hi, mean, dev] = [h.lo, h.hi, h.mean, h.stdev].map(json::number);
                    let head = format!("\"low\": {lo}, \"high\": {hi}, \"mean\": {mean}, \"stdev\": {dev}");
                    format!("\n      \"{}\": {{{head}, \"counts\": {}}}", q.name(), list(&h.counts))
                };
                let all: Vec<String> = HistQty::ALL.iter().zip(&h.h).map(one).collect();
                o.raw("histograms", format!("{{{}\n    }}", all.join(",")));
                o.array("ccdf_db", &h.ccdf_db);
                o.array("ccdf_probability", &h.ccdf_prob);
            }
            Output::Constellation(c) => {
                o.num("removed_offset_hz", c.removed_hz);
                o.nums(&[("scale", c.scale), ("rms", c.rms), ("mag_stdev", c.mag_stdev)]);
                o.array("i", &c.i);
                o.array("q", &c.q);
            }
            Output::Pulses(p) => {
                o.raw("truncated", p.truncated);
                o.nums(&[("noise_dbfs", p.noise_db), ("threshold_dbfs", p.threshold_db)]);
                o.nums(&[("mean_width_s", p.mean_width), ("mean_pri_s", p.mean_pri), ("duty", p.duty)]);
                o.array("pri_groups_s", &p.pri_groups);
                o.rows("pulses", &p.pulses, |u| values(&pulse_row(u)));
            }
            Output::Autocorrelation(a) => o.rows("peaks", &a.peaks, |p| vec![("lag_s", p.x), ("correlation", p.v)]),
            Output::Search(Err(_)) => {}
            Output::Search(Ok(r)) => {
                o.num("template_s", r.template_s);
                o.raw("truncated", r.truncated);
                o.rows("hits", &r.hits, |p| vec![("time_s", p.x), ("score", p.v)]);
            }
            Output::Symbols(y) => {
                o.nums(&[("estimated_rate_hz", y.est_rate), ("estimated_t0_s", y.est_t0)]);
                o.nums(&[("line_snr_db", y.line_snr_db), ("rate_hz", y.rate), ("t0_s", y.t0)]);
                o.nums(&[
                    ("xn_peak_hz", y.power.hz),
                    ("xn_carrier_hz", y.power_carrier_hz),
                    ("xn_peak_db", y.power.db),
                ]);
                o.array("symbol_time_s", &y.sym_t);
                o.array("symbol_value", &y.sym_v);
            }
            Output::Cyclo(c) => {
                o.raw("np", c.np);
                o.raw("p", c.p);
                o.raw("l", c.l);
                o.rows("peaks", &c.peaks, |p| vec![("alpha_hz", p.x), ("db", p.v)]);
            }
            Output::Demod(d) => self.demod_members(d, o),
            Output::RangeDoppler(d) => {
                o.raw("pulses", d.pulses);
                o.raw("pulses_found", d.pulses_found);
                o.nums(&[("pri_s", d.pri), ("prf_hz", d.prf), ("first_pulse_s", d.first_pulse)]);
                o.text("reference", self.req.rdop.reference.name());
                o.nums(&[("reference_s", d.ref_len), ("delay_lo_s", d.delays.0), ("delay_hi_s", d.delays.1)]);
                o.num("doppler_step_hz", d.doppler_step);
                o.num("unambiguous_range_m", d.range_of(d.pri));
                o.num("unambiguous_doppler_hz", d.prf / 2.0);
                o.num("unambiguous_speed_mps", d.speed_of(d.prf / 2.0));
                o.nums(&[("peak_db", d.peak_db), ("floor_db", d.floor_db)]);
                if !d.warn.is_empty() {
                    o.text("warning", &d.warn);
                }
                o.rows("points", &d.points, |p| values(&point_row(p)));
            }
            Output::PhaseNoise(p) => {
                o.nums(&[("carrier_hz", p.carrier_hz), ("drift_hz_per_s", p.drift)]);
                o.nums(&[("offset_from_hz", p.range.0), ("offset_to_hz", p.range.1)]);
                o.nums(&[("integrated_from_hz", p.integrated.0), ("integrated_to_hz", p.integrated.1)]);
                o.num("phase_error_rms_deg", p.rms_rad * 180.0 / std::f64::consts::PI);
                o.num("jitter_rms_s", p.jitter_s);
                o.text("warning", &p.warn);
                o.array("offset_hz", &p.f);
                o.array("dbc_per_hz", &p.l);
                o.rows("decades", &p.decades, |d| vec![("offset_hz", d.f), ("dbc_per_hz", d.dbc)]);
                o.rows("spurs", &p.spurs, |d| vec![("offset_hz", d.f), ("dbc", d.dbc)]);
            }
            Output::Detect(d) => {
                o.raw("truncated", d.truncated);
                o.nums(&[("noise_dbfs_bin", d.noise_db), ("threshold_dbfs_bin", d.threshold_db)]);
                o.nums(&[("rbw_hz", d.rbw_hz), ("row_s", d.row_s)]);
                o.raw("ffts_per_row", d.layout.ffts_per_row);
                o.rows("signals", &d.signals, |u| values(&signal_row(u)));
            }
        }
    }

    fn demod_members(&self, d: &DigitalRes, o: &mut Obj) {
        o.text("mode", self.req.digital.mode.name());
        o.nums(&[("rate_hz", d.rate), ("carrier_hz", d.carrier_hz), ("threshold", d.threshold)]);
        o.raw("symbols", d.sym_t.len());
        o.raw("bits_per_symbol", d.bits_per_symbol);
        o.raw("truncated", d.truncated);
        if let Some(e) = &d.error {
            o.nums(&[("evm_rms_pct", 100.0 * e.evm_rms), ("evm_rms_db", e.evm_db())]);
            o.nums(&[("evm_peak_pct", 100.0 * e.evm_peak), ("evm_peak_s", d.sym_t[e.peak_at])]);
            o.num("magnitude_error_rms_pct", 100.0 * e.mag_rms);
            o.num("phase_error_rms_deg", e.ph_rms * 180.0 / std::f64::consts::PI);
            o.raw("evm_unsure", e.unsure);
        }
        o.rows("repeats", &d.periods, |b| vec![("bits", b.len as f64), ("score", b.score)]);
        o.text("bits", &bit_text(&d.bits));
        if !self.req.digital.table {
            return;
        }
        let scaled = |v: &[f32], by: f64| v.iter().map(|&x| f64::from(x) * by).collect::<Vec<_>>();
        o.array("time_s", &d.sym_t);
        match &d.error {
            None => o.array("value", &scaled(&d.soft, 1.0)),
            Some(e) => {
                o.array("i", &scaled(&d.soft, 1.0));
                o.array("q", &scaled(&d.soft_q, 1.0));
                o.array("evm_pct", &scaled(&e.evm, 100.0));
                o.array("magnitude_error_pct", &scaled(&e.mag, 100.0));
                o.array("phase_error_deg", &scaled(&e.ph, 180.0 / std::f64::consts::PI));
            }
        }
    }
}

fn spectrum_text(s: &mut String, p: &SpectrumRes) {
    line!(s, "# rbw_hz={} averages={} total_dbfs={}", g(p.rbw_hz, 6), p.averages, f(p.total_db, 3));
    if let Some(b) = &p.band {
        let [db, lo, hi] = [b.db, b.acpr_lo_db, b.acpr_hi_db].map(|v| f(v, 3));
        line!(s, "# band_dbfs={db} acpr_low_dbc={lo} acpr_high_dbc={hi}");
    }
    line!(s, "freq_hz,avg_dbfs,max_dbfs,min_dbfs");
    for (i, &x) in p.f.iter().enumerate() {
        line!(s, "{},{},{},{}", f(x, 6), f(p.avg_db[i], 3), f(p.max_db[i], 3), f(p.min_db[i], 3));
    }
    if let Some(d) = &p.density {
        line!(s, "# density: the fraction of the FFTs in each {} dB; cells with none are left out", g(d.step, 6));
        line!(s, "density_freq_hz,density_dbfs,fraction");
        density_cells(d).iter().for_each(|c| line!(s, "{},{},{}", f(c.f, 6), f(c.db, 3), g(c.frac, 6)));
    }
}

fn list(v: &[f64]) -> String {
    let all: Vec<String> = v.iter().map(|&v| json::number(v)).collect();
    format!("[{}]", all.join(", "))
}

/// The members of "result", each one on its own line.
#[derive(Default)]
struct Obj(String);
impl Obj {
    fn raw(&mut self, key: &str, value: impl std::fmt::Display) {
        let comma = if self.0.is_empty() { "" } else { "," };
        self.0 += &format!("{comma}\n    \"{key}\": {value}");
    }
    fn num(&mut self, key: &str, v: f64) {
        self.raw(key, json::number(v));
    }
    fn nums(&mut self, all: &[(&str, f64)]) {
        all.iter().for_each(|&(key, v)| self.num(key, v));
    }
    fn text(&mut self, key: &str, v: &str) {
        self.raw(key, json::quote(v));
    }
    fn array(&mut self, key: &str, v: &[f64]) {
        self.raw(key, list(v));
    }
    /// An array of objects, one on a line; `each` gives the members of one.
    fn rows<T>(&mut self, key: &str, v: &[T], each: impl Fn(&T) -> Vec<(&'static str, f64)>) {
        let row = |x: &T| {
            let m: Vec<String> = each(x).iter().map(|(k, v)| format!("\"{k}\": {}", json::number(*v))).collect();
            format!("\n      {{{}}}", m.join(", "))
        };
        let all: Vec<String> = v.iter().map(row).collect();
        let end = if v.is_empty() { "" } else { "\n    " };
        self.raw(key, format!("[{}{end}]", all.join(",")));
    }
}
