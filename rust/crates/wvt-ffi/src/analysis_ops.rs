//! The analysis of a region as columns, in the order of `visit` in
//! `rust/cpp/parity_dsp.cpp`: for each kind, single values in rows, and each member of
//! a list as a column. The last two columns are the reports, a byte in each number.
use std::time::Instant;

use wvt_dsp::analysis::*;
use wvt_dsp::detect::{DetectRes, Detection};
use wvt_dsp::engine::{never, Source};

use crate::dsp_ops::{wide, Args, Columns};

/// One column for each of the listed values of the items.
macro_rules! members {
    ($c:expr, $v:expr, |$u:ident| $($m:expr),+) => {
        $($c.push($v.iter().map(|$u| $m).collect());)+
    };
}
fn bytes(s: &str) -> Vec<f64> {
    s.bytes().map(f64::from).collect()
}
pub fn signals(c: &mut Columns, v: &[Detection]) {
    members!(c, v, |u| u.t0, u.t1, u.f_lo, u.f_hi, u.f_center, u.power_db, u.peak_db, u.snr_db, u.cells as f64);
}

pub fn run(src: Source, options: &str, a: &mut Args) -> Result<(Columns, f64), String> {
    let mut q = AnaReq { kind: AnaKind::ALL[a.u()], ..Default::default() };
    q.reg = AnaRegion { src, s0: a.i(), s1: a.i(), chan: a.channel(), max_samples: a.i() };
    (q.cons.symbol_rate, q.cons.symbol_t0, q.cons.normalize) = (a.f(), a.f(), a.b());
    (q.pulse.max_pulses, q.pulse.overlay_pulses, q.corr.max_hits) = (a.u(), a.u(), a.u());
    (q.sym.min_rate, q.sym.max_rate, q.sym.eye_symbols, q.sym.eye_bins) = (a.f(), a.f(), a.i(), a.i());
    (q.digital.max_symbols, q.detect.max_rows, q.detect.max_signals) = (a.u(), a.i(), a.u());
    let reports = a.b();
    q.rdop.gaps = a.column().iter().map(|&g| g as i64).collect();
    q.set_options(options)?;
    let start = Instant::now();
    let r = compute(&q, &never, None).expect("not cancelled");
    let secs = start.elapsed().as_secs_f64();
    let out = match &r.out {
        Err(_) | Ok(Output::Search(Err(_))) => return Err(r.report() + &r.report_json()),
        Ok(out) => out,
    };
    let mut c = vec![vec![r.rate, r.center, r.wanted as f64, r.used as f64, r.t0]];
    columns(&mut c, out);
    if reports {
        c.extend([bytes(&r.report()), bytes(&r.report_json())]);
    }
    Ok((c, secs))
}

/// All the settings after some options.
pub fn options(src: Source, list: &str) -> Result<Columns, String> {
    let mut q = AnaReq { reg: AnaRegion { src, ..Default::default() }, ..Default::default() };
    q.set_options(list)?;
    let AnaReq { measure: m, spectrum: s, hist: h, cons: o, pulse: p, corr: c, sym: y, .. } = &q;
    let AnaReq { cyclo, digital: g, detect: t, phase, rdop: r, .. } = &q;
    let b = |v: bool| f64::from(u8::from(v));
    let band = s.band.unwrap_or_default();
    let (n, i) = (|v: usize| v as f64, |v: i64| v as f64);
    let eye = (i(y.eye_symbols), i(y.eye_bins));
    Ok(vec![
        vec![i(q.reg.max_samples), i(m.nfft), n(m.window as usize)],
        vec![
            i(s.nfft),
            n(s.window as usize),
            s.overlap,
            b(s.band.is_some()),
            band.0,
            band.1,
            b(s.density),
            s.density_step_db,
        ],
        vec![
            i(h.bins),
            n(o.carrier as usize),
            o.manual_hz,
            o.power.into(),
            b(o.normalize),
            i(o.bins),
            n(o.max_points),
            o.symbol_rate,
            o.symbol_t0,
        ],
        vec![
            b(p.auto_threshold),
            p.threshold_db,
            p.hysteresis_db,
            p.min_width_s,
            n(p.smooth),
            n(p.max_pulses),
            n(p.overlay_pulses),
        ],
        vec![b(c.search), i(c.template.0), i(c.template.1), i(c.range.0), i(c.range.1), c.threshold, n(c.max_hits)],
        vec![
            n(y.method as usize),
            y.min_rate,
            y.max_rate,
            y.rate,
            b(y.t0.is_some()),
            y.t0.unwrap_or(0.0),
            n(y.trace as usize),
            eye.0,
            eye.1,
            y.power.into(),
        ],
        vec![i(cyclo.np), i(cyclo.max_p)],
        vec![
            n(g.mode as usize),
            g.rate,
            b(g.auto_threshold),
            g.threshold,
            b(g.differential),
            g.loop_gain,
            n(g.max_symbols),
            b(g.table),
        ],
        vec![
            n(t.nfft),
            n(t.window as usize),
            t.resolution_s,
            b(t.auto_threshold),
            t.threshold_db,
            t.gap_s,
            t.gap_hz,
            t.min_bw_hz,
            t.min_dur_s,
            i(t.max_rows),
            n(t.max_signals),
        ],
        vec![i(phase.per_decade), phase.integrate.0, phase.integrate.1],
        vec![
            n(r.reference as usize),
            n(r.ref_pulse),
            i(r.template.0),
            i(r.template.1),
            n(r.pulses),
            r.pulse_db,
            n(r.range_window as usize),
            n(r.doppler_window as usize),
            b(r.remove_zero),
            r.delays.0,
            r.delays.1,
            r.range_db,
        ],
    ])
}
/// The bit raster and the symbol cursors.
pub fn raster(text: &str, a: &mut Args) -> Columns {
    let (min, max, most, width) = (a.u(), a.u(), a.u(), a.u());
    let (offset, hits, invert, all) = (a.i(), a.u(), a.b(), a.b());
    let (rate, t0, from, to, handle) = (a.f(), a.f(), a.f(), a.f(), a.f());
    let bits: Vec<u8> = a.column().iter().map(|&b| b as u8).collect();
    let mut c = Columns::new();
    members!(c, bit_periods(&bits, min, max, most), |p| p.len as f64, p.score);
    let pattern = parse_bit_pattern(text.as_bytes());
    c.push(vec![pattern.is_some().into()]);
    let pattern = pattern.unwrap_or_default();
    c.push(pattern.iter().map(|&b| b.into()).collect());
    let found = find_bits(&bits, &pattern, invert, hits);
    c.push(found.iter().map(|&h| h as f64).collect());
    members!(c, bit_rows(bits.len(), width, offset, (!all).then_some(&found[..])), |r| r.start as f64, r.end as f64);
    let s = symbol_cursors(rate, t0, from, to, 2000).unwrap_or_default();
    let back = rate_from_handle(s.s0, handle, s.n).unwrap_or(0.0);
    c.extend([s.x, vec![s.s0, s.handle, s.n as f64, back]]);
    c
}
pub fn region(src: Source, a: &mut Args) -> Columns {
    let kind = AnaKind::ALL[a.u()];
    let (row_s, rbw_hz) = (a.f(), a.f());
    let u = Detection { t0: a.f(), t1: a.f(), f_lo: a.f(), f_hi: a.f(), f_center: a.f(), ..Default::default() };
    let within = (a.i(), a.i());
    let g = AnaRegion { src, chan: a.channel(), ..Default::default() };
    let d = DetectRes {
        row_s,
        rbw_hz,
        signals: Vec::new(),
        truncated: false,
        noise_db: 0.0,
        threshold_db: 0.0,
        layout: Default::default(),
        search: (0.0, 0.0),
        image: Default::default(),
        time: (0.0, 0.0),
        freq: (0.0, 0.0),
        display: (0.0, 0.0),
    };
    let r = detect_region(&g, &d, &u, kind, within);
    let ch = r.chan.expect("a channel");
    vec![vec![r.s0 as f64, r.s1 as f64, ch.taps as f64], vec![ch.offset, ch.bw]]
}

fn columns(c: &mut Columns, out: &Output) {
    match out.clone() {
        Output::Measure(m) => {
            c.push(vec![m.mean_db, m.peak_db, m.papr_db]);
            c.push(vec![m.noise_db, m.snr_db]);
            c.push(vec![m.dc_i, m.dc_q]);
            c.push(vec![m.dc_db, m.gain_imb_db, m.phase_imb_deg]);
            c.push(vec![m.carrier_hz, m.centroid_hz, m.rbw_hz]);
            c.push(vec![m.obw_hz(), m.obw.0, m.obw.1, m.bw26_hz(), m.bw26.0, m.bw26.1]);
            c.extend([m.f, m.psd_db]);
        }
        Output::Spectrum(s) => {
            c.push(vec![s.averages as f64]);
            c.push(vec![s.rbw_hz, s.total_db]);
            c.extend([s.f, s.avg_db, s.max_db, s.min_db]);
            c.extend(s.band.iter().flat_map(|b| [b.db, b.acpr_lo_db, b.acpr_hi_db].map(|v| vec![v])));
            let d = s.density.unwrap_or_default();
            c.push(vec![d.cols as f64, d.levels as f64]);
            if d.cols > 0 {
                c.push(vec![d.f0, d.f1, d.db0, d.step, d.ffts]);
                c.push(wide(&d.frac));
            }
        }
        Output::Histogram(h) => {
            for h in h.h {
                c.push(vec![h.lo, h.hi, h.mean, h.stdev]);
                c.push(h.counts);
            }
            c.push([&h.papr[..], &[h.peak_db]].concat());
            c.extend([h.ccdf_db, h.ccdf_prob]);
        }
        Output::Constellation(o) => {
            c.push(vec![o.bins as f64]);
            c.push(vec![o.removed_hz]);
            c.push(vec![o.scale, o.extent, o.rms, o.mag_stdev]);
            c.extend([wide(&o.density), o.i, o.q]);
        }
        Output::Pulses(p) => {
            c.push(vec![p.truncated.into()]);
            c.push(vec![p.noise_db, p.threshold_db]);
            c.push(vec![p.mean_width, p.mean_pri]);
            c.push(vec![p.duty]);
            members!(c, p.pulses, |u| u.toa, u.width, u.pri, u.peak_db, u.mean_db, u.freq_hz, u.chirp, u.rise, u.fall);
            c.push(p.pri_groups);
            c.push(p.overlay_t);
            c.push(vec![p.overlay_db.len() as f64]);
            c.extend(p.overlay_db.iter().map(|v| wide(v)));
        }
        Output::Autocorrelation(a) => {
            c.extend([a.lag, a.r]);
            members!(c, a.peaks, |p| p.x, p.v);
        }
        Output::Search(r) => {
            let r = r.unwrap_or_default();
            c.push(vec![r.template_s, r.truncated.into()]);
            c.extend([r.t, r.score]);
            members!(c, r.hits, |p| p.x, p.v);
        }
        Output::Symbols(s) => {
            c.push(vec![s.est_rate, s.rate]);
            c.push(vec![s.est_t0, s.t0]);
            c.push(vec![s.line_snr_db, s.power.db]);
            c.extend([s.line_f, s.line_db, s.power.f, s.power.spectrum_db]);
            c.push(vec![s.power.hz, s.power_carrier_hz]);
            c.extend([wide(&s.trace_t), wide(&s.trace_y), s.sym_t, s.sym_v]);
            let e = s.eye.unwrap_or(Eye { hi: 1.0, ..Default::default() });
            c.extend([vec![e.w as f64, e.h as f64], vec![e.lo, e.hi], wide(&e.counts)]);
        }
        Output::Cyclo(o) => {
            c.push([o.image.w, o.image.h, o.np, o.p, o.l, o.samples as usize].map(|v| v as f64).to_vec());
            c.extend([wide(&o.image.px), o.alpha, o.profile_db]);
            members!(c, o.peaks, |p| p.x, p.v);
        }
        Output::Demod(d) => {
            c.push(vec![d.bits_per_symbol as f64, d.first_bit_symbol as f64, d.truncated.into()]);
            c.push(vec![d.rate, d.carrier_hz]);
            c.push(vec![d.threshold]);
            c.extend([d.sym_t, wide(&d.soft), wide(&d.soft_q), d.bits.iter().map(|&b| b.into()).collect()]);
            let e = d.error.unwrap_or_default();
            c.extend([wide(&e.evm), wide(&e.mag), wide(&e.ph)]);
            if !e.evm.is_empty() {
                c.push(vec![e.evm_rms, e.evm_peak, e.mag_rms, e.ph_rms, e.scale]);
                c.push(vec![e.peak_at as f64, e.unsure.into()]);
            }
            members!(c, d.periods, |p| p.len as f64, p.score);
        }
        Output::Detect(d) => {
            c.push(vec![d.truncated.into(), d.layout.ffts_per_row as f64, d.layout.rows as f64, d.layout.nfft as f64]);
            c.push(vec![d.noise_db, d.threshold_db, d.display.0.into(), d.display.1.into()]);
            c.push(vec![d.rbw_hz, d.row_s, d.search.0, d.search.1, d.time.0, d.time.1, d.freq.0, d.freq.1]);
            signals(c, &d.signals);
            c.push(vec![d.image.w as f64, d.image.h as f64]);
            c.push(wide(&d.image.px));
        }
        Output::PhaseNoise(p) => {
            c.push(vec![p.carrier_hz, p.drift]);
            c.push(vec![p.range.0, p.range.1, p.integrated.0, p.integrated.1]);
            c.push(vec![p.rms_rad, p.jitter_s]);
            c.extend([p.f, p.l]);
            members!(c, p.decades, |d| d.f, d.dbc);
            members!(c, p.spurs, |d| d.f, d.dbc);
            c.push(bytes(&p.warn));
        }
        Output::RangeDoppler(d) => {
            c.push([d.pulses, d.pulses_found, d.weaker, d.image.w, d.image.h].map(|v| v as f64).to_vec());
            c.push(vec![d.pri, d.prf, d.first_pulse, d.ref_len, d.fc.unwrap_or(0.0)]);
            c.push(vec![d.delays.0, d.delays.1, d.doppler_step]);
            c.push(vec![d.peak_db, d.floor_db]);
            c.push(wide(&d.image.px));
            members!(c, d.points, |p| p.delay_s, p.range_m, p.doppler_hz, p.speed_mps, p.db);
            c.push(bytes(&d.warn));
        }
    }
}
