//! The tabs for the levels of a signal: the measurements, the spectrum, the histograms with the
//! CCDF, and the constellation.
use egui::{Grid, Ui};
use wvt_dsp::analysis::{AnaKind, AnaRes, CarrierFix, HistQty, Output};
use wvt_io::snapshot::SnapPlot;

use super::super::siggen::value;
use super::*;
use crate::axis::Format;
use crate::plot::{plot, y_axis_width, Axis, Options};

const BAND: Color32 = Color32::from_rgb(255, 153, 230);
const HZ: Format = Format::Si { unit: "Hz", offset: 0.0 };

/// The frequencies of a result.
fn band(f: &[f64]) -> View {
    match (f.first(), f.last()) {
        (Some(a), Some(b)) if b > a => View::new(*a, *b),
        _ => View::new(0.0, 1.0),
    }
}

impl Tab {
    /// The axes of a spectrum, in Hz and dB.
    fn axes(&mut self, f: View, db: View) -> (Axis<'_>, Axis<'_>) {
        if std::mem::take(&mut self.fit) {
            (self.x, self.y) = (f, db);
        }
        let far = View::new(f.min - f.span(), f.max + f.span());
        let x = Axis { view: &mut self.x, limits: far, min_span: f.span() * 1e-9, fit: Some(f), format: HZ, label: "" };
        let limits = View::new(-1000.0, 1000.0);
        let y = Axis { view: &mut self.y, limits, min_span: 1e-3, fit: Some(db), format: Format::Plain, label: "dBFS" };
        (x, y)
    }
}

/// An axis that always shows all of `view`.
fn whole<'a>(view: &'a mut View, format: Format, label: &'a str) -> Axis<'a> {
    Axis { limits: *view, min_span: 0.0, fit: None, view, format, label }
}

impl Analysis {
    pub(super) fn measurements(&mut self, ui: &mut Ui, r: Option<&AnaRes>, snapshots: &mut Snapshots) {
        let p = &mut self.req.measure;
        ui.horizontal(|ui| {
            fft_size(ui, &mut p.nfft);
            fft_window(ui, &mut p.window);
        });
        let Some(Ok(Output::Measure(m))) = r.map(|r| &r.out) else { return };
        let hz = |v: f64, digits| fmt_si(v, "Hz", digits);
        let db = |v: f64, unit| number(v, 2, unit);
        let dc = if m.dc_i.is_finite() { format!("I {:.5}, Q {:.5}", m.dc_i, m.dc_q) } else { "-".into() };
        let rows = [
            ("Mean power", db(m.mean_db, "dBFS"), ""),
            ("Peak power", db(m.peak_db, "dBFS"), ""),
            ("PAPR", db(m.papr_db, "dB"), "Peak power over mean power (crest factor)"),
            ("Carrier", hz(m.carrier_hz, 9), "The peak of the spectrum, interpolated"),
            ("Centroid", hz(m.centroid_hz, 9), "The power-weighted mean frequency (over the noise floor)"),
            ("Occupied BW (99 %)", hz(m.obw_hz(), 5), "The band that has 99 % of the power"),
            ("  from", hz(m.obw.0, 9), ""),
            ("  to", hz(m.obw.1, 9), ""),
            ("-26 dB bandwidth", hz(m.bw26_hz(), 5), "From the lowest to the highest bin 26 dB under the peak"),
            ("Noise floor", db(m.noise_db, "dBFS/bin"), "The 20th percentile of the spectrum bins"),
            ("SNR", db(m.snr_db, "dB"), "In the occupied bandwidth, over the noise floor"),
            ("DC offset", dc, ""),
            ("DC power", db(m.dc_db, "dBc"), "The DC power over the total power"),
            ("I/Q gain imbalance", db(m.gain_imb_db, "dB"), "The I power over the Q power, after the DC is removed"),
            ("I/Q phase imbalance", number(m.phase_imb_deg, 3, "degrees"), "The angle from 90 degrees between I and Q"),
            ("RBW", hz(m.rbw_hz, 5), ""),
        ];
        ui.horizontal_top(|ui| {
            ui.spacing_mut().interact_size.y = 0.0;
            Grid::new("measurements").num_columns(2).striped(true).min_col_width(em(ui) * 9.0).show(ui, |ui| {
                for (name, text, tip) in rows {
                    let r = ui.label(name);
                    if !tip.is_empty() {
                        r.on_hover_text(tip);
                    }
                    ui.label(text);
                    ui.end_row();
                }
            });
            let levels = around(&m.psd_db, 5.0);
            let (x, y) = self.tabs[AnaKind::Measure as usize].axes(band(&m.f), levels);
            let legend = vec![("Spectrum", A), ("Noise floor and 99 % band", C), ("Carrier", B)];
            plot(ui, "measurements", Options { size: ui.available_size(), legend, ..Default::default() }, x, y, |p| {
                p.line(&m.f, &m.psd_db, A);
                let shade = p.area(View::new(m.obw.0, m.obw.1), View::new(levels.min + 5.0, m.noise_db));
                p.painter().rect_filled(shade, 0.0, C.gamma_multiply(0.12));
                p.hline(m.noise_db, C);
                p.vline(m.carrier_hz, B);
                snapshots.note_plot(SnapPlot::Analysis, p, None);
            });
        });
    }

    pub(super) fn spectrum(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &mut Viewer, snapshots: &mut Snapshots) {
        let (p, look) = (&mut self.req.spectrum, &mut self.look);
        ui.horizontal_wrapped(|ui| {
            fft_size(ui, &mut p.nfft);
            fft_window(ui, &mut p.window);
            label(ui, "Overlap", width(ui, 6.0));
            if let Some(o) = si_field(ui, "overlap", p.overlap * 100.0, "%", 6.0, "") {
                p.overlap = o.clamp(0.0, 95.0) / 100.0;
            }
            ui.checkbox(&mut look.max_hold, "Max");
            ui.checkbox(&mut look.min_hold, "Min");
            ui.checkbox(&mut p.density, "Density").on_hover_text(
                "Show how often each level occurs at each frequency (a persistence spectrum).\n\
                 It shows short signals that the average hides. A smaller FFT size shows them better.",
            );
            if p.density {
                label(ui, "Step", width(ui, 5.0));
                value(ui, &mut p.density_step_db, 0.1..=10.0, 0.02, " dB");
                let tip = "On: rare signals show. Off: the color is in proportion to the time.";
                ui.checkbox(&mut v.density_log, "Log colors").on_hover_text(tip);
            }
        });
        let Some((r, Ok(Output::Spectrum(s)))) = r.map(|r| (r, &r.out)) else { return };
        let (db, dbc) = (|v| number(v, 2, "dBFS"), |v| number(v, 2, "dBc"));
        let mut line = format!("RBW {}, {} averages, total {}", fmt_si(s.rbw_hz, "Hz", 4), s.averages, db(s.total_db));
        line += &match &s.band {
            Some(b) => format!(
                ".  Between the frequency markers: {}, ACPR lower {}, upper {}",
                db(b.db),
                dbc(b.acpr_lo_db),
                dbc(b.acpr_hi_db)
            ),
            None => ".  Turn on the frequency markers (F) for the channel power and the ACPR.".into(),
        };
        ui.label(line).on_hover_text(
            "ACPR: the power in the bands of the same width below and above the band\n\
             between the frequency markers, relative to the power in that band.",
        );
        let mut levels = around(&s.avg_db, 5.0);
        if look.max_hold {
            levels.max = levels.max.max(around(&s.max_db, 5.0).max);
        }
        if look.min_hold {
            // An empty bin is -200 dB.
            levels.min = levels.min.min(around(&s.min_db, 5.0).min).max(levels.max - 200.0);
        }
        if p.density {
            levels.min -= 15.0; // the single FFTs spread under the average
        }
        let mut legend = vec![("Average", A)];
        legend.extend(look.max_hold.then_some(("Max hold", B)));
        legend.extend(look.min_hold.then_some(("Min hold", C)));
        let (density, image) = (p.density, &mut self.density);
        let (x, y) = self.tabs[AnaKind::Spectrum as usize].axes(band(&s.f), levels);
        plot(ui, "spectrum", Options { size: ui.available_size(), legend, ..Default::default() }, x, y, |p| {
            if let Some(d) = s.density.as_ref().filter(|_| density) {
                image.density(p, d, v);
            }
            for (on, db, color) in [(look.max_hold, &s.max_db, B), (look.min_hold, &s.min_db, C), (true, &s.avg_db, A)]
            {
                if on {
                    p.line(&s.f, db, color);
                }
            }
            if let Some((lo, hi)) = r.req.spectrum.band {
                for (f, color) in [(2.0 * lo - hi, 0.35), (lo, 1.0), (hi, 1.0), (2.0 * hi - lo, 0.35)] {
                    p.vline(f, BAND.gamma_multiply(color));
                }
            }
            snapshots.note_plot(SnapPlot::Analysis, p, None);
        });
    }

    pub(super) fn histogram(&mut self, ui: &mut Ui, r: Option<&AnaRes>, snapshots: &mut Snapshots) {
        let (p, look) = (&mut self.req.hist, &mut self.look);
        ui.horizontal(|ui| {
            ui.label("Show");
            choose(ui, "quantity", &mut look.quantity, 6.0, HistQty::ALL.map(|q| (q, q.name().to_string())));
            label(ui, "Bins", width(ui, 6.0));
            if let Some(n) = si_field(ui, "bins", p.bins as f64, "", 6.0, "") {
                p.bins = n.clamp(10.0, 4096.0) as i64;
            }
            ui.checkbox(&mut look.log_counts, "Log counts");
        });
        let Some(Ok(Output::Histogram(all))) = r.map(|r| &r.out) else { return };
        let (h, log) = (&all.h[look.quantity as usize], look.log_counts);
        let unit = ["FS", "FS", "FS", "Hz", "rad"][look.quantity as usize];
        let [p1, p01, p001] = all.papr;
        ui.label(format!(
            "Mean {}, standard deviation {}.   CCDF: {p1:.2} dB at 1 %, {p01:.2} dB at 0.1 %, {p001:.2} dB at 0.01 %, \
             peak {:.2} dB",
            fmt_si(h.mean, unit, 5),
            fmt_si(h.stdev, unit, 5),
            all.peak_db
        ));
        let room = ui.available_size();
        ui.horizontal_top(|ui| {
            // A bin with one value is over the bottom of the axis.
            let height = |n: f64| if log { n.max(0.5).log10() } else { n };
            let most = height(h.counts.iter().fold(1.0, |m, n| n.max(m)));
            let low = if log { height(0.0) } else { 0.0 };
            let (mut x, mut y) = (View::new(h.lo, h.hi), View::new(low, most + (most - low) * 0.04));
            let x_axis = whole(&mut x, Format::Si { unit, offset: 0.0 }, look.quantity.name());
            let y_axis = whole(&mut y, if log { Format::Log } else { Format::Plain }, "Count");
            let size = vec2((room.x * 0.55).floor(), room.y);
            plot(ui, "histogram", Options { size, locked: true, ..Default::default() }, x_axis, y_axis, |p| {
                let bars = View::new(h.lo, h.hi);
                p.bars(bars, h.counts.iter().map(|n| height(*n)), A.gamma_multiply(0.8));
                snapshots.note_plot(SnapPlot::Analysis, p, None);
            });

            let gray = Color32::from_rgba_unmultiplied(178, 178, 178, 153);
            let gauss: Vec<f64> = (0..=120).map(|k| f64::from(k) * 0.1).collect();
            let chance: Vec<f64> =
                gauss.iter().map(|x| (1.0 - 10f64.powf(x / 10.0)) * std::f64::consts::LOG10_E).collect();
            let measured: Vec<f64> = all.ccdf_prob.iter().map(|p| p.max(1e-7).log10()).collect();
            let mut x = View::fit(all.ccdf_db.iter().chain(&gauss).copied()).unwrap_or(View::new(0.0, 12.0));
            let mut y = View::new(-6.0, 0.0);
            let x_axis = whole(&mut x, Format::Plain, "dB over the mean power");
            let y_axis = whole(&mut y, Format::Log, "Probability");
            let legend = vec![("CCDF of the power", A), ("Gaussian noise", gray)];
            let o = Options { size: vec2(ui.available_width(), room.y), locked: true, legend, ..Default::default() };
            plot(ui, "ccdf", o, x_axis, y_axis, |p| {
                p.line(&all.ccdf_db, &measured, A);
                p.line(&gauss, &chance, gray);
            });
        });
    }

    pub(super) fn constellation(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &Viewer, snapshots: &mut Snapshots) {
        let known = self.symbol_clock().is_some();
        let (p, look) = (&mut self.req.cons, &mut self.look);
        ui.horizontal_wrapped(|ui| {
            ui.label("Carrier offset");
            let all = CarrierFix::ALL.map(|c| (c, c.name().to_string()));
            ui.scope(|ui| choose(ui, "carrier", &mut p.carrier, 13.0, all)).response.on_hover_text(
                "How to remove a carrier offset that is left after the channel filter:\n\
                 None; Manual (type it); Mean frequency (FM, FSK, a tone);\n\
                 x^N peak (M-PSK: also removes the mean phase).",
            );
            if p.carrier == CarrierFix::Manual {
                if let Some(hz) = si_field(ui, "manual", p.manual_hz, "Hz", 10.0, "") {
                    p.manual_hz = hz;
                }
            } else if p.carrier == CarrierFix::PowerN {
                ui.label("N");
                let all = [2, 4, 8].map(|n| (n, n.to_string()));
                let list = ui.scope(|ui| choose(ui, "power", &mut p.power, 5.0, all));
                list.response.on_hover_text("2: BPSK, 4: QPSK and QAM, 8: 8-PSK");
            }
            ui.checkbox(&mut p.normalize, "Normalize");
            ui.checkbox(&mut look.symbols_only, "Symbols only").on_hover_text(if known {
                "One point at each symbol center, with the rate and the timing of the Symbols tab."
            } else {
                "One point at each symbol center. Open the Symbols tab first: it finds the rate and the timing."
            });
            ui.checkbox(&mut look.point_density, "Density");
        });
        let Some((r, Ok(Output::Constellation(c)))) = r.map(|r| (r, &r.out)) else { return };
        let one = if r.req.cons.symbol_rate > 0.0 { ", one point per symbol" } else { "" };
        ui.label(format!(
            "Removed offset {}, RMS magnitude {:.4}, magnitude deviation {:.4} ({:.1} %){one}",
            fmt_si(c.removed_hz, "Hz", 6),
            c.rms,
            c.mag_stdev,
            100.0 * c.mag_stdev / c.rms.max(1e-12)
        ));
        // The same scale on both axes.
        let beside = vec2(y_axis_width(ui) + em(ui) * 1.6, em(ui) * 3.4);
        let size = beside + egui::Vec2::splat((ui.available_size() - beside).min_elem().max(0.0));
        let all = View::new(-c.extent, c.extent);
        let (mut x, mut y) = (all, all);
        let (x, y) = (whole(&mut x, Format::Plain, "I"), whole(&mut y, Format::Plain, "Q"));
        let (density, image) = (look.point_density, &mut self.points);
        plot(ui, "constellation", Options { size, locked: true, ..Default::default() }, x, y, |p| {
            if density && c.bins > 0 {
                image.counts(p, &c.density, c.bins, (all, all), v.colormap);
            } else {
                p.dots(&c.i, &c.q, A);
            }
            p.vline(0.0, Color32::from_white_alpha(51));
            p.hline(0.0, Color32::from_white_alpha(51));
            snapshots.note_plot(SnapPlot::Analysis, p, None);
        });
    }
}
