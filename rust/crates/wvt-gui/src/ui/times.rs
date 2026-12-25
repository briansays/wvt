//! The right side: the channel, and the demodulated signals over time.
use egui::{vec2, Color32, ScrollArea, Ui};
use wvt_common::num::{fmt_g, fmt_si};
use wvt_dsp::engine::{AmMode, DemodRes, PmMode, Series};
use wvt_io::marker::MeasPlot;
use wvt_io::snapshot::SnapPlot;

use super::fields::{choose, label, number, options, room, row, si_field, weak, width, WARN};
use super::{App, HOVER, POINTS, TIME_MARKER};
use crate::axis::{Format, View};
use crate::plot::{em, plot, text_width, Axis, Options, Plot};
use crate::points::{frame_of, is_time_plot};
use crate::viewer::{Demod, TimePlot};

const I: Color32 = Color32::from_rgb(89, 179, 255);
const Q: Color32 = Color32::from_rgb(255, 140, 64);

impl TimePlot {
    fn color(self) -> Color32 {
        match self {
            Self::Iq => I,
            Self::Am => Color32::from_rgb(102, 230, 128),
            Self::Fm => Color32::from_rgb(242, 204, 77),
            Self::Pm => Color32::from_rgb(217, 128, 255),
        }
    }
    fn name(self) -> &'static str {
        ["I / Q", "AM", "FM", "PM"][self as usize]
    }
    fn snap(self) -> SnapPlot {
        [SnapPlot::Iq, SnapPlot::Am, SnapPlot::Fm, SnapPlot::Pm][self as usize]
    }
    fn meas(self) -> MeasPlot {
        [MeasPlot::I, MeasPlot::Am, MeasPlot::Fm, MeasPlot::Pm][self as usize]
    }
    fn traces(self, d: &DemodRes) -> Vec<(&Series, Color32)> {
        match self {
            Self::Iq => vec![(&d.i, I), (&d.q, Q)],
            Self::Am => vec![(&d.am, self.color())],
            Self::Fm => vec![(&d.fm, self.color())],
            Self::Pm => vec![(&d.pm, self.color())],
        }
    }
    fn axis(self, d: &Demod) -> (&'static str, Format) {
        match self {
            Self::Iq => ("amplitude", Format::Plain),
            Self::Am => (["envelope", "envelope (dB)", "m(t)"][d.am_mode as usize], Format::Plain),
            Self::Fm => ("inst. freq", Format::Value("Hz")),
            Self::Pm => (if d.pm_degrees { "phase (deg)" } else { "phase (rad)" }, Format::Plain),
        }
    }
    /// The measurements beside the name.
    fn readout(self, d: &DemodRes, degrees: bool) -> String {
        let g = |v: f64| fmt_g(v, 4);
        match self {
            Self::Iq => {
                let s = &d.s_pwr;
                format!("power  mean {:.1} dBFS   min {:.1}   max {:.1}", s.mean, s.min, s.max)
            }
            Self::Am => {
                let s = &d.s_am;
                format!("mod index m = {:.3}   mean {}   min {}   max {}", d.am_index, g(s.mean), g(s.min), g(s.max))
            }
            Self::Fm => {
                let s = &d.s_fm;
                let hz = |v: f64, digits| fmt_si(v, "Hz", digits);
                let peak = (s.max - s.mean).abs().max((s.min - s.mean).abs());
                format!("mean {}   pk dev {}   rms dev {}", hz(s.mean, 5), hz(peak, 4), hz(s.rms, 4))
            }
            Self::Pm => {
                let (s, unit) = (&d.s_pm, if degrees { "deg" } else { "rad" });
                format!("pk-pk {} {unit}   rms {} {unit}", g(s.max - s.min), g(s.rms))
            }
        }
    }
}

impl App {
    pub(super) fn time_side(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| self.channel_row(ui));
        ui.separator();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let em = em(ui);
            let shown = self.viewer.show.iter().filter(|s| **s).count().max(1) as f32;
            // A header is one row, or two when the readout wraps.
            let rows = if ui.available_width() < width(ui, 70.0) { 2.0 } else { 1.0 };
            let header = rows * (ui.spacing().interact_size.y + ui.spacing().item_spacing.y) + 0.4 * em;
            // The part of the window: inside the area, it is the height of the view.
            let room = ui.clip_rect().height() - 4.0 * header - 4.0;
            let fit = (room / shown - ui.spacing().item_spacing.y).max(em * 9.0);
            let height = if self.viewer.plot_height > 0.0 { self.viewer.plot_height } else { fit.floor() };
            for which in TimePlot::ALL {
                ui.push_id(which.name(), |ui| self.time_plot(ui, which, height));
                ui.add_space(em * 0.4 - 4.0);
            }
        });
    }

    fn channel_row(&mut self, ui: &mut Ui) {
        let v = &mut self.viewer;
        let tip = "Shift, low-pass filter and decimate a channel before demodulating (C).\n\
                   Drag the cyan lines in the waterfall/spectrum, or Ctrl+Click there to tune.";
        ui.checkbox(&mut v.demod.chan_on, "Channel").on_hover_text(tip);
        let on = v.demod.chan_on;
        ui.add_enabled_ui(on, |ui| {
            label(ui, "Offset", width(ui, 13.0));
            let tip = "Channel center relative to the capture center frequency";
            if let Some(f) = si_field(ui, "offset", v.demod.chan.offset, "Hz", 13.0, tip) {
                v.demod.chan.offset = f;
            }
            label(ui, "BW", width(ui, 11.0));
            let tip = "Channel filter bandwidth (two-sided)";
            if let Some(bw) = si_field(ui, "bw", v.demod.chan.bw, "Hz", 11.0, tip) {
                v.set_channel_bw(bw);
            }
            let tip = "Put the channel on the strongest signal in the visible spectrum,\n\
                       and set BW to its estimated width";
            if ui.button("To peak").on_hover_text(tip).clicked() {
                v.channel_to_peak();
            }
        });
        let d = &mut v.demod;
        options(ui, "Filter taps, decimation, squelch, the point budget and the plot height", false, |ui| {
            row(ui, "Taps", "FIR length, 0 = auto", |ui| number(ui, &mut d.chan.taps, 0..=16383, 1.0));
            let tip = "Decimation factor, 0 = auto (output rate ~ 2x BW)";
            row(ui, "Decim", tip, |ui| number(ui, &mut d.chan.decim, 0..=100_000, 0.2));
            row(ui, "Squelch", "Blank FM/PM where the signal power is below the level", |ui| {
                ui.checkbox(&mut d.squelch, "");
                ui.add_enabled_ui(d.squelch, |ui| {
                    number(ui, &mut d.squelch_db, -300.0..=100.0, 0.5);
                    ui.label("dB");
                });
            });
            let tip = "Maximum demodulated samples processed at full resolution.\nWider views are sampled sparsely.";
            row(ui, "Max pts", tip, |ui| number(ui, &mut d.max_dense, 10_000..=200_000_000, 1e4));
            let tip = "Height of each plot in pixels, 0 = fit the window";
            row(ui, "Plot height", tip, |ui| number(ui, &mut v.plot_height, 0.0..=2000.0, 1.0));
        });
        if let Some((_, d)) = &v.demodulated {
            let (rate, points) = (fmt_si(d.out_rate, "Sps", 4), fmt_si(d.n_out as f64, "", 4));
            let info = format!("out {rate} | D={} | taps={} | {points} pts", d.decim, d.taps);
            room(ui, text_width(ui, &info) + text_width(ui, "  SPARSE"));
            ui.label(weak(info));
            if d.sparse {
                ui.colored_label(WARN, "SPARSE").on_hover_text(
                    "View exceeds 'Max pts': showing short demodulated blocks per pixel.\n\
                     Zoom in (or raise Max pts in the channel options) for full resolution.",
                );
            }
        }
    }

    fn time_plot(&mut self, ui: &mut Ui, which: TimePlot, height: f32) {
        let k = which as usize;
        let top = ui.cursor().top();
        let menu = ui.make_persistent_id("menu");
        let open = ui.data_mut(|d| d.remove_temp::<bool>(menu)).unwrap_or(false);
        ui.horizontal_wrapped(|ui| {
            let v = &mut self.viewer;
            ui.checkbox(&mut v.show[k], egui::RichText::new(which.name()).color(which.color()));
            options(ui, "Options for this plot (or right-click the plot)", open, |ui| {
                plot_options(ui, which, &mut v.demod, &mut v.auto_y[k]);
            });
            if let (true, Some((_, d))) = (v.show[k], &v.demodulated) {
                let text = which.readout(d, v.demod.pm_degrees);
                room(ui, text_width(ui, &text));
                ui.label(weak(text));
            }
        });
        if !self.viewer.show[k] {
            return;
        }

        let v = &self.viewer;
        let (mut time, mut values) = (v.time, v.values[k]);
        let traces = v.demodulated.as_ref().map_or(Vec::new(), |(_, d)| which.traces(d));
        let fit = |seen: Option<View>| {
            let inside = |(s, _): &(&Series, Color32)| {
                let (a, b) = seen.map_or((0, s.t.len()), |v| {
                    (s.t.partition_point(|t| *t < v.min), s.t.partition_point(|t| *t <= v.max))
                });
                s.y[a..b.max(a)].to_vec()
            };
            View::fit(traces.iter().flat_map(inside))
        };
        if let (true, Some(all)) = (v.auto_y[k], fit(Some(v.time))) {
            values = all;
        }
        let ends = traces.first().and_then(|(s, _)| Some(View::new(*s.t.first()?, *s.t.last()?)));
        let x = Axis {
            view: &mut time,
            limits: v.time_limits(),
            min_span: 4.0 / v.fs.max(1.0),
            fit: ends.filter(|e| e.span() > 0.0),
            format: Format::Si { unit: "s", offset: 0.0 },
            label: "",
        };
        let (name, format) = which.axis(&v.demod);
        let y = Axis {
            view: &mut values,
            limits: View::new(-1e12, 1e12),
            min_span: 1e-12,
            fit: fit(None),
            format,
            label: name,
        };
        let legend = if which == TimePlot::Iq { vec![("I", I), ("Q", Q)] } else { vec![] };
        let size = vec2(ui.available_width(), height);
        let mut menu_wanted = false;
        plot(ui, "plot", Options { size, legend, ..Default::default() }, x, y, |p| {
            if let Some((_, d)) = &self.viewer.demodulated {
                for (s, color) in which.traces(d) {
                    p.line(&s.t, &s.y, color);
                }
            }
            if self.viewer.show_time_markers {
                for (t, name) in self.viewer.time_markers.iter_mut().zip(["T1", "T2"]) {
                    p.drag_x(name, t, TIME_MARKER, 1.0);
                }
            }
            self.analysis.cursors(p);
            self.export.shade(p, &self.viewer);
            self.audio.head(p, &self.viewer, true);
            if let Some((t, _, _)) = p.clicked.filter(|c| c.2.shift) {
                self.audio.play_from(t, &mut self.viewer);
            }
            self.points(p, which.meas());
            if let Some((t, _)) = p.pointer {
                self.next_hover.time = Some(t);
            }
            if let Some(t) = self.hover.time {
                p.vline(t, HOVER);
            }
            menu_wanted = p.menu;
            // With its header: the name and the measurements.
            self.snapshots.note_plot(which.snap(), p, Some(top));
        });
        if menu_wanted {
            ui.data_mut(|d| d.insert_temp(menu, true));
        }
        self.viewer.time = time;
        // An automatic range comes from the data again in the next frame.
        self.viewer.values[k] = values;
    }

    /// In a plot: its point markers (P2 with the differences), those of the other plots as faint
    /// lines on the axes that they share, and M or Alt+click for a new one.
    pub(super) fn points(&mut self, p: &mut Plot, frame: MeasPlot) {
        let v = &mut self.viewer;
        if is_time_plot(frame) {
            v.points.seconds_per_point = p.distance(vec2(1.0, 0.0)).0;
        }
        let free = !p.ui.ctx().egui_wants_keyboard_input();
        let m = p.ui.input(|i| {
            let first = |e: &egui::Event| {
                matches!(e, egui::Event::Key { key: egui::Key::M, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none())
            };
            i.events.iter().any(first)
        });
        let alt = p.clicked.filter(|c| c.2.alt && !c.2.shift && !c.2.command).map(|c| (c.0, c.1));
        if let Some((x, y)) = alt.or(p.pointer.filter(|_| free && m)) {
            v.place_point(frame, x, y, p.distance(vec2(8.0, 3.0)));
        }
        if !v.points.shown {
            return;
        }
        for k in 0..2 {
            let m = v.points.at[k];
            let Some(plot) = m.plot else { continue };
            let (name, faint) = (["P1", "P2"][k], POINTS[k].gamma_multiply(0.45));
            let at = match plot {
                MeasPlot::Waterfall => Some((m.f, m.t)),
                MeasPlot::Spectrum => v.point_value(k).map(|y| (m.f, y)),
                _ => v.point_value(k).map(|y| (m.t, y)),
            };
            if let (true, Some(mut at)) = (frame_of(plot) == frame, at) {
                let deltas = if k == 1 { v.point_deltas(false) } else { String::new() };
                let text = if deltas.is_empty() { name.to_string() } else { format!("{name}  {deltas}") };
                p.note(at.0, at.1, faint, &text);
                if p.drag_point(name, &mut at, POINTS[k]) {
                    // On a trace only the time or the frequency moves; the value follows it.
                    let m = &mut v.points.at[k];
                    match plot {
                        MeasPlot::Waterfall => (m.f, m.t) = at,
                        MeasPlot::Spectrum => m.f = at.0,
                        _ => m.t = at.0,
                    }
                }
                continue;
            }
            let (time, freq) = (plot.has_time().then_some(m.t), plot.has_freq().then_some(m.f));
            let (x, y) = match frame {
                MeasPlot::Waterfall => (freq, time),
                MeasPlot::Spectrum => (freq, None),
                _ => (time, None),
            };
            if let Some(x) = x {
                p.vline(x, faint);
                p.tag_x(x, faint, name);
            }
            if let Some(y) = y {
                p.hline(y, faint);
                p.tag_y(y, faint, name);
            }
        }
    }
}

fn plot_options(ui: &mut Ui, which: TimePlot, d: &mut Demod, auto_y: &mut bool) {
    let smooth = |ui: &mut Ui, v: &mut usize, tip: &str| row(ui, "Smooth", tip, |ui| number(ui, v, 1..=100_000, 0.2));
    match which {
        TimePlot::Iq => {}
        TimePlot::Am => {
            row(ui, "Mode", "", |ui| {
                let all = [(AmMode::Linear, "Linear"), (AmMode::Decibel, "dB"), (AmMode::Normalized, "Normalized (m)")];
                choose(ui, "mode", &mut d.am_mode, 18.0, all.map(|(m, n)| (m, n.into())))
            });
            smooth(ui, &mut d.am_smooth, "Moving-average length in output samples");
        }
        TimePlot::Fm => {
            let tip = "Moving-average length in output samples (post-discriminator low-pass)";
            smooth(ui, &mut d.fm_smooth, tip);
            let tip = "Show frequency relative to the channel center instead of the capture center";
            row(ui, "Rel. to channel", tip, |ui| ui.checkbox(&mut d.fm_relative, ""));
        }
        TimePlot::Pm => {
            let tip = "Detrended removes the best-fit line, i.e. any residual carrier offset";
            row(ui, "Mode", tip, |ui| {
                let all = [
                    (PmMode::Wrapped, "Wrapped"),
                    (PmMode::Unwrapped, "Unwrapped"),
                    (PmMode::Detrended, "Unwrapped, detrended"),
                ];
                choose(ui, "mode", &mut d.pm_mode, 20.0, all.map(|(m, n)| (m, n.into())))
            });
            smooth(ui, &mut d.pm_smooth, "Moving-average length in output samples");
            row(ui, "Degrees", "Show the phase in degrees instead of radians", |ui| ui.checkbox(&mut d.pm_degrees, ""));
        }
    }
    row(ui, "Auto Y", "Fit the Y axis to the data in view", |ui| ui.checkbox(auto_y, ""));
}
