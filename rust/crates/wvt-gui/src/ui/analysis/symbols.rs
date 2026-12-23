//! The tabs for the clocks in a signal: the symbols, with their cursors in the viewer, and the
//! phase noise.
use egui::{Align, Layout, Stroke};
use wvt_dsp::analysis::{rate_from_handle, symbol_cursors, SymMethod, SymTrace, SymbolRes};
use wvt_io::snapshot::SnapPlot;

use super::*;

const CURSOR: Color32 = Color32::from_rgba_premultiplied(178, 62, 62, 178);
const HANDLE: Color32 = Color32::from_rgba_premultiplied(204, 122, 41, 204);
/// The most symbol values to copy.
const VALUES: usize = 100_000;

impl Analysis {
    fn symbol_result(&self) -> Option<&SymbolRes> {
        match &self.tabs[AnaKind::Symbols as usize].result.as_ref()?.out {
            Ok(Output::Symbols(s)) => Some(s),
            _ => None,
        }
    }
    /// There is a clock for the cursors in the viewer.
    pub fn cursors_ready(&self) -> bool {
        self.symbol_result().is_some_and(|s| s.rate > 0.0 || self.req.sym.rate > 0.0)
    }
    /// The symbol centers on a time plot of the viewer. S0 moves the timing, and the second
    /// handle the rate.
    pub fn cursors(&mut self, p: &mut Plot) {
        if !self.look.viewer_cursors || !self.cursors_ready() {
            return;
        }
        let Some(s) = self.symbol_result() else { return };
        // The settings first: a drag shows at once, before the tab calculates again.
        let rate = if self.req.sym.rate > 0.0 { self.req.sym.rate } else { s.rate };
        let t0 = self.req.sym.t0.unwrap_or(s.t0);
        let seen = p.x_view();
        let Some(c) = symbol_cursors(rate, t0, seen.min, seen.max, 2000) else { return };
        for t in &c.x {
            p.vline(*t, Color32::from_white_alpha(56));
        }
        let (mut first, mut handle) = (c.s0, c.handle);
        let moved = p.drag_x("S0", &mut first, CURSOR, 2.0);
        let turned = p.drag_x("Sn", &mut handle, HANDLE, 2.0);
        p.tag_x(first, CURSOR, "S0");
        p.tag_x(handle, HANDLE, &format!("S{}", c.n));
        let q = &mut self.req.sym;
        if moved {
            (q.t0, q.rate) = (Some(first), rate);
        } else if let Some(new) = rate_from_handle(c.s0, handle, c.n).filter(|_| turned) {
            (q.t0, q.rate) = (Some(c.s0), new);
        }
    }

    pub(super) fn symbols(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &mut Viewer, snapshots: &mut Snapshots) {
        let (p, look) = (&mut self.req.sym, &mut self.look);
        ui.horizontal_wrapped(|ui| {
            ui.label("Detector");
            let all = SymMethod::ALL.map(|m| (m, m.name().to_string()));
            ui.scope(|ui| choose(ui, "detector", &mut p.method, 15.0, all)).response.on_hover_text(
                "What shows the symbol clock:\nEnvelope: shaped PSK and QAM\nEnvelope changes: OOK and ASK\n\
                 Frequency changes: FSK, and PSK with sharp edges",
            );
            label(ui, "Rate", width(ui, 10.0));
            let tip = "Empty: use the estimate. Type a rate to set the cursors yourself.";
            optional(ui, "symbol rate", &mut p.rate, "Bd", 10.0, "estimate", tip);
            label(ui, "Search", width(ui, 8.0) * 2.0 + 20.0);
            optional(ui, "least rate", &mut p.min_rate, "Bd", 8.0, "auto", "");
            ui.label("to");
            optional(ui, "most rate", &mut p.max_rate, "Bd", 8.0, "auto", "");
            label(ui, "Trace", width(ui, 5.0));
            choose(ui, "trace", &mut p.trace, 5.0, SymTrace::ALL.map(|t| (t, t.name().to_string())));
            label(ui, "x^N", width(ui, 5.0));
            power(ui, &mut p.power);
        });
        let Some((r, Ok(Output::Symbols(s)))) = r.map(|r| (r, &r.out)) else { return };
        let (n, hz) = (r.req.sym.power, |v: f64| fmt_si(v, "Hz", 6));
        ui.horizontal(|ui| {
            ui.label(format!(
                "Estimate {} (line {:.1} dB over the median){}.  x^{n}: peak at {}, carrier offset {} ({:.1} dB)",
                fmt_si(s.est_rate, "Bd", 7),
                s.line_snr_db,
                if s.line_snr_db < 6.0 { ", weak: try another detector" } else { "" },
                hz(s.power.hz),
                hz(s.power_carrier_hz),
                s.power.db
            ));
            if p.t0.is_some() && ui.small_button("Use the estimated timing").clicked() {
                p.t0 = None;
            }
        });
        let mut demodulate = false;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!s.sym_v.is_empty(), |ui| {
                ui.checkbox(&mut look.viewer_cursors, "Cursors in the viewer").on_hover_text(
                    "Show the symbol cursors on the I/Q, AM, FM and PM plots of the viewer.\n\
                     There, drag S0 to move the timing, and the second handle to change the rate.",
                );
                let tip = "The trace at each cursor (the first 100000), separated by commas";
                if ui.button("Copy symbol values").on_hover_text(tip).clicked() {
                    let values: Vec<String> = s.sym_v.iter().take(VALUES).map(|v| fmt_g(*v, 6)).collect();
                    v.status = format!("Copied {} symbol values", values.len());
                    ui.copy_text(values.join(","));
                }
                demodulate = ui.button("Use in Demodulation").clicked();
            });
            let (n, rate) = (s.sym_v.len(), fmt_si(s.rate, "Bd", 7));
            ui.label(weak(format!("{n} symbols at {rate}. Drag the red cursor to move the timing.")));
        });
        let room = ui.available_size();
        let gap = ui.spacing().item_spacing;
        let height = ((room.y - gap.y) / 2.0).floor();
        let trace = r.req.sym.trace.name();
        let hidden = View::new(0.0, 1.0);
        ui.horizontal_top(|ui| {
            self.symbol_trace(ui, vec2((room.x * 0.62).floor(), height), r, s, snapshots);
            let half = r.req.sym.eye_symbols as f64 / 2.0;
            let (x, y) = (View::new(-half, half), s.eye.as_ref().map_or(hidden, |e| View::new(e.lo, e.hi)));
            // All the same value: some room around it.
            let seen = if y.span() > 1e-9 * y.mid().abs() { y } else { View::new(y.mid() - 0.5, y.mid() + 0.5) };
            let axes = ((x, Format::Plain, "Symbols"), (seen, Format::Plain, trace));
            fixed(ui, "eye", vec2(ui.available_width(), height), &[("Eye", A)], axes, |p| {
                if let Some(e) = &s.eye {
                    self.eye.counts(p, &e.counts, e.w, (x, y), v.colormap);
                }
            });
        });
        ui.horizontal_top(|ui| {
            let mut line = |name, size, title, (xs, ys, at): (&[f64], &[f64], f64), unit, label| {
                let all = |v: &[f64]| View::fit(v.iter().copied()).unwrap_or(hidden);
                let axes = ((all(xs), Format::Si { unit, offset: 0.0 }, label), (all(ys), Format::Plain, "dB"));
                fixed(ui, name, size, &[(title, A)], axes, |p| {
                    p.line(xs, ys, A);
                    p.vline(at, B);
                });
            };
            let size = vec2(((room.x - gap.x) / 2.0).floor(), height);
            line("clock line", size, "Symbol clock line", (&s.line_f, &s.line_db, s.est_rate), "Bd", "Rate");
            let title = match n {
                2 => "Spectrum of x^2",
                8 => "Spectrum of x^8",
                _ => "Spectrum of x^4",
            };
            let power = (&s.power.f[..], &s.power.spectrum_db[..], s.power.hz);
            line("power line", size, title, power, "Hz", "Frequency from the channel center");
        });
        if demodulate {
            (self.req.digital.rate, self.tab) = (s.rate, AnaKind::Demod);
        }
    }

    /// The trace with the cursors. The first one in view moves the timing.
    fn symbol_trace(&mut self, ui: &mut Ui, size: egui::Vec2, r: &AnaRes, s: &SymbolRes, snapshots: &mut Snapshots) {
        let period = if s.rate > 0.0 { 1.0 / s.rate } else { 0.0 };
        let end = s.trace_t.last().map_or(1.0, |t| f64::from(*t)).max(1e-12);
        let all = View::new(0.0, end);
        let start = if period > 0.0 { View::new(0.0, end.min(40.0 * period)) } else { all };
        let mut x = *self.trace.get_or_insert(start);
        // Only the samples in view, and not more than a plot can show.
        let sample = |t: f64| (t * r.rate).clamp(0.0, s.trace_y.len() as f64) as usize;
        let (a, b) = (sample(x.min - 1.0 / r.rate), sample(x.max + 2.0 / r.rate));
        let seen = (a..b).step_by(((b - a) / 20_000).max(1));
        let (xs, ys): (Vec<f64>, Vec<f64>) = seen.map(|k| (f64::from(s.trace_t[k]), f64::from(s.trace_y[k]))).unzip();
        let mut y = View::fit(ys.iter().copied()).unwrap_or(View::new(-1.0, 1.0));
        let x_axis = Axis {
            view: &mut x,
            limits: View::new(-0.02 * end, 1.02 * end),
            min_span: 4.0 / r.rate,
            fit: Some(all),
            format: SECONDS,
            label: "Time from the region start",
        };
        let y_axis = whole(&mut y, Format::Plain, r.req.sym.trace.name());
        let q = &mut self.req.sym;
        plot(ui, "trace", Options { size, ..Default::default() }, x_axis, y_axis, |p| {
            p.line(&xs, &ys, A);
            let (seen, t0) = (p.x_view(), s.t0 - r.t0);
            if period > 0.0 && seen.span() / period < 2000.0 {
                let first = t0 + ((seen.min - t0) / period).ceil() * period;
                let at: Vec<f64> =
                    (0..2001).map(|k| first + f64::from(k) * period).take_while(|t| *t <= seen.max).collect();
                let last = s.trace_y.len().saturating_sub(1);
                let value = |t: &f64| s.trace_y.get(sample((t + 0.5 / r.rate).max(0.0)).min(last));
                let values: Vec<f64> = at.iter().map(|t| value(t).map_or(0.0, |v| f64::from(*v))).collect();
                for t in &at {
                    p.vline(*t, Color32::from_white_alpha(46));
                }
                p.dots(&at, &values, 5.0, B);
                let mut cursor = at.first().copied().unwrap_or(t0);
                if p.drag_x("cursor", &mut cursor, CURSOR, 2.0) {
                    q.t0 = Some(cursor + r.t0);
                    if q.rate <= 0.0 {
                        q.rate = s.rate;
                    }
                }
            }
            snapshots.note_plot(SnapPlot::Analysis, p, None);
        });
        self.trace = Some(x);
    }

    pub(super) fn phase_noise(&mut self, ui: &mut Ui, r: Option<&AnaRes>, snapshots: &mut Snapshots) {
        let p = &mut self.req.phase;
        ui.horizontal(|ui| {
            ui.label("Points per decade");
            const STEPS: [i64; 5] = [5, 10, 20, 50, 100];
            let mut n = STEPS.into_iter().rev().find(|s| p.per_decade >= *s).unwrap_or(5);
            let list = ui.scope(|ui| choose(ui, "per decade", &mut n, 6.0, STEPS.map(|n| (n, n.to_string()))));
            if list.inner {
                p.per_decade = n;
            }
            let tip = "Each point is the mean of the FFT bins around it. Fewer points give a smoother curve.";
            list.response.on_hover_text(tip);
            let tip = "The carrier offsets of the integrated phase error and of the jitter";
            label(ui, "Integrate from", width(ui, 8.0));
            optional(ui, "from", &mut p.integrate.0, "Hz", 8.0, "start", tip);
            ui.label("to");
            optional(ui, "to", &mut p.integrate.1, "Hz", 8.0, "end", tip);
        });
        let Some(Ok(Output::PhaseNoise(o))) = r.map(|r| &r.out) else { return };
        if !o.warn.is_empty() {
            ui.colored_label(WARN, &o.warn);
        }
        let room = ui.available_size();
        ui.horizontal_top(|ui| {
            let side = (room.x * 0.4).min(em(ui) * 21.0).floor();
            ui.allocate_ui_with_layout(vec2(side, room.y), Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(vec2(side, room.y));
                ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let error = format!("{} deg RMS", fmt_g(o.rms_rad.to_degrees(), 4));
                    let jitter = format!("{} RMS", fmt_si(o.jitter_s, "s", 4));
                    let known = |v: f64, text: String| if v.is_finite() { text } else { "-".into() };
                    let rows = [
                        ("Carrier", fmt_si(o.carrier_hz, "Hz", 10), "The mean frequency in the region"),
                        ("Drift", fmt_si(o.drift, "Hz/s", 4), "The linear drift, which is removed"),
                        ("Phase error", known(o.rms_rad, error), "Integrated between the two offsets, with the spurs"),
                        ("Jitter", known(o.jitter_s, jitter), "The phase error as a time, at the carrier frequency"),
                        ("  from", fmt_si(o.integrated.0, "Hz", 4), ""),
                        ("  to", fmt_si(o.integrated.1, "Hz", 4), ""),
                    ];
                    let rows = rows.map(|(name, text, tip)| (name.to_string(), text, tip)).into_iter();
                    let decade = |d: &wvt_dsp::analysis::PhaseSpur| {
                        (format!("L({})", fmt_si(d.f, "Hz", 3)), number(d.dbc, 2, "dBc/Hz"), "")
                    };
                    readout(ui, "phase noise", rows.chain(o.decades.iter().map(decade)));
                    let tip = "Lines in the spectrum of the phase. They are not in the curve.";
                    ui.label(format!("{} spurs", o.spurs.len())).on_hover_text(tip);
                    let spur = |d: &wvt_dsp::analysis::PhaseSpur| (fmt_si(d.f, "Hz", 6), number(d.dbc, 2, "dBc"), "");
                    let head = ("Offset".to_string(), "Level".to_string(), "");
                    if !o.spurs.is_empty() {
                        readout(ui, "spurs", std::iter::once(head).chain(o.spurs.iter().map(spur)));
                    }
                });
            });
            let log = |v: f64| v.max(1e-12).log10();
            let fs: Vec<f64> = o.f.iter().map(|f| log(*f)).collect();
            let (at, dbc): (Vec<f64>, Vec<f64>) = o.spurs.iter().map(|d| (log(d.f), d.dbc)).unzip();
            let levels = around(o.l.iter().chain(&dbc), 5.0);
            let band = View::new(log(o.range.0), log(o.range.1).max(log(o.range.0) + 1e-3));
            let tab = &mut self.tabs[AnaKind::PhaseNoise as usize];
            tab.fit_to(band, levels);
            let x = Axis {
                view: &mut tab.x,
                limits: View::new(band.min - 1.0, band.max + 1.0),
                min_span: 1e-3,
                fit: Some(band),
                format: Format::Log("Hz"),
                label: "Offset from the carrier",
            };
            let y = Axis {
                view: &mut tab.y,
                limits: View::new(-1000.0, 1000.0),
                min_span: 1e-3,
                fit: Some(levels),
                format: Format::Plain,
                label: "dBc/Hz (spurs: dBc)",
            };
            let mut legend = vec![("L(f)", A)];
            legend.extend((!at.is_empty()).then_some(("Spurs (dBc)", B)));
            let part = o.integrated.0 > o.range.0 || o.integrated.1 < o.range.1;
            legend.extend(part.then_some(("Integration", C)));
            plot(ui, "phase noise", Options { size: ui.available_size(), legend, ..Default::default() }, x, y, |p| {
                p.line(&fs, &o.l, A);
                for (x, y) in at.iter().zip(&dbc) {
                    p.painter().line_segment([p.at(*x, levels.min), p.at(*x, *y)], Stroke::new(1.0, B));
                }
                p.dots(&at, &dbc, 5.0, B);
                if part {
                    p.vline(log(o.integrated.0), C);
                    p.vline(log(o.integrated.1), C);
                }
                snapshots.note_plot(SnapPlot::Analysis, p, None);
            });
        });
    }
}
