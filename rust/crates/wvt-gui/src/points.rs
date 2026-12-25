//! Point measurements (issue #80): two markers, P1 and P2, and the differences between them.
//! On a time plot a marker goes on the trace, to a peak or a valley when one is near.
use wvt_common::num::{fmt_g, fmt_si};
use wvt_dsp::engine::{AmMode, DemodReq, DemodRes, WaterfallRes};
use wvt_dsp::measure::{nearest_index, snap_index};
use wvt_io::marker::{MeasPlot, PointMarker};

use crate::viewer::Viewer;

#[derive(Debug, Clone, Default)]
pub struct Points {
    pub shown: bool,
    pub at: [PointMarker; 2],
    /// The one that the next placement replaces, when both are set.
    next: usize,
    /// A trace value, for while the marker is out of the view.
    kept: [Option<(f64, DemodReq, PointMarker)>; 2],
    /// Of the time plots: how near a sample must be to read its value.
    pub seconds_per_point: f64,
}

pub fn is_time_plot(p: MeasPlot) -> bool {
    p.has_time() && p != MeasPlot::Waterfall
}
/// The plot that a marker is drawn on: I and Q share one.
pub fn frame_of(p: MeasPlot) -> MeasPlot {
    if p == MeasPlot::Q {
        MeasPlot::I
    } else {
        p
    }
}
fn value_name(p: MeasPlot) -> &'static str {
    match p {
        MeasPlot::I => "I",
        MeasPlot::Q => "Q",
        MeasPlot::Am => "AM",
        MeasPlot::Fm => "FM",
        MeasPlot::Pm => "PM",
        MeasPlot::Waterfall | MeasPlot::Spectrum => "P",
    }
}
/// The settings that change the values of a trace, without the samples in view.
fn value_key(r: &DemodReq) -> DemodReq {
    DemodReq { s0: 0, s1: 0, max_dense: 0, display_points: 0, ..r.clone() }
}

impl Points {
    pub fn new(shown: bool, at: [PointMarker; 2]) -> Points {
        let next = usize::from(at[0].plot.is_some() && at[1].plot.is_none());
        Points { shown, at, next, ..Default::default() }
    }
    pub fn clear(&mut self) {
        (self.at, self.next) = (Default::default(), 0);
    }
    pub fn any(&self) -> bool {
        self.at.iter().any(|p| p.plot.is_some())
    }
    pub fn map(&mut self, time: impl Fn(f64) -> f64, freq: impl Fn(f64) -> f64) {
        for p in &mut self.at {
            p.t = time(p.t);
            if p.plot.is_some_and(MeasPlot::has_freq) {
                p.f = freq(p.f);
            }
        }
    }
    /// The first free marker, else the older one.
    fn slot(&self) -> usize {
        self.at.iter().position(|p| p.plot.is_none()).unwrap_or(self.next)
    }
    fn put(&mut self, m: PointMarker) {
        let k = self.slot();
        self.at[k] = m;
        self.next = 1 - k;
        self.shown = true;
    }
}

type Trace<'a> = (&'a [f64], &'a [f64]);
fn trace<'a>(p: MeasPlot, dm: Option<&'a DemodRes>, wf: Option<&'a WaterfallRes>) -> Option<Trace<'a>> {
    let s = match p {
        MeasPlot::Waterfall => return None,
        MeasPlot::Spectrum => return wf.map(|w| (&w.spec_f[..], &w.spec_avg[..])),
        MeasPlot::I => &dm?.i,
        MeasPlot::Q => &dm?.q,
        MeasPlot::Am => &dm?.am,
        MeasPlot::Fm => &dm?.fm,
        MeasPlot::Pm => &dm?.pm,
    };
    Some((&s.t, &s.y))
}

impl Viewer {
    fn trace(&self, p: MeasPlot) -> Option<Trace<'_>> {
        trace(p, self.demodulated.as_ref().map(|d| &d.1), self.waterfall.as_ref())
    }

    /// The value at a marker: from the plotted data when a sample is near, else (time plots) the
    /// value last read with the same settings.
    pub fn point_value(&mut self, k: usize) -> Option<f64> {
        let m = self.points.at[k];
        let plot = m.plot?;
        if plot == MeasPlot::Waterfall {
            return self.level_at(m.t, m.f).map(f64::from);
        }
        let key = if is_time_plot(plot) { m.t } else { m.f };
        let read = |(xs, ys): Trace| {
            let i = nearest_index(xs, key)?;
            let gap = |a: usize, b: usize| Some(xs.get(b)? - xs.get(a)?);
            let gaps = [i.checked_sub(1).and_then(|h| gap(h, i)), gap(i, i + 1)];
            let step = gaps.into_iter().flatten().reduce(f64::min).unwrap_or(0.0);
            let near = if is_time_plot(plot) { 2.0 * self.points.seconds_per_point } else { 0.0 };
            ((xs[i] - key).abs() <= near.max(1.5 * step)).then(|| ys.get(i).copied())?.filter(|v| v.is_finite())
        };
        let v = self.trace(plot).and_then(read);
        if !is_time_plot(plot) {
            return v;
        }
        let settings = value_key(&self.demodulated.as_ref()?.0);
        if let Some(v) = v {
            self.points.kept[k] = Some((v, settings, m));
            return Some(v);
        }
        self.points.kept[k].as_ref().filter(|c| c.1 == settings && c.2 == m).map(|c| c.0)
    }

    fn value_text(&self, p: MeasPlot, v: Option<f64>) -> String {
        let Some(v) = v.filter(|v| v.is_finite()) else { return "?".into() };
        let req = self.demodulated.as_ref().map(|d| &d.0);
        match p {
            MeasPlot::Fm => fmt_si(v, "Hz", 5),
            MeasPlot::Am if req.is_some_and(|r| r.am_mode == AmMode::Decibel) => format!("{} dB", fmt_g(v, 4)),
            MeasPlot::Pm => {
                format!("{} {}", fmt_g(v, 4), if req.is_some_and(|r| r.pm_degrees) { "deg" } else { "rad" })
            }
            MeasPlot::Waterfall | MeasPlot::Spectrum => format!("{v:.1} dB"),
            _ => fmt_g(v, 4),
        }
    }
    /// "t=... f=... AM=..."
    fn point_text(&mut self, k: usize) -> Option<String> {
        let m = self.points.at[k];
        let plot = m.plot?;
        let v = self.point_value(k);
        let mut s = String::new();
        if plot.has_time() {
            s += &format!("t={} ", fmt_si(m.t, "s", 7));
        }
        if plot.has_freq() {
            s += &format!("f={} ", fmt_si(m.f - if self.rel_freq { self.fc } else { 0.0 }, "Hz", 8));
        }
        Some(format!("{s}{}={}", value_name(plot), self.value_text(plot, v)))
    }
    /// P2 minus P1 for each quantity that both have. `full`: with 1/dT and the samples.
    pub fn point_deltas(&mut self, full: bool) -> String {
        let [a, b] = self.points.at;
        let (Some(pa), Some(pb)) = (a.plot, b.plot) else { return String::new() };
        let mut parts = Vec::new();
        if pa.has_time() && pb.has_time() {
            let dt = b.t - a.t;
            let mut s = format!("dT={}", fmt_si(dt, "s", 6));
            if full {
                s += &interval(dt, self.fs);
            }
            parts.push(s);
        }
        if pa.has_freq() && pb.has_freq() {
            parts.push(format!("dF={}", fmt_si(b.f - a.f, "Hz", 6)));
        }
        if pa.same_value(pb) {
            let d = self.point_value(0).zip(self.point_value(1)).map(|(a, b)| b - a);
            let name = if pa == pb { value_name(pa) } else { "A" }; // I with Q: an amplitude
            parts.push(format!("d{name}={}", self.value_text(pa, d)));
        }
        parts.join("  ")
    }
    /// For the status bar.
    pub fn point_readout(&mut self) -> Option<String> {
        if !self.points.shown {
            return None;
        }
        match self.points.at.map(|p| p.plot.is_some()) {
            [true, true] => {
                let d = self.point_deltas(true);
                Some(format!("P1-P2 {}", if d.is_empty() { "(no shared axis)" } else { &d }))
            }
            [true, false] => self.point_text(0).map(|t| format!("P1 {t}")),
            [false, true] => self.point_text(1).map(|t| format!("P2 {t}")),
            [false, false] => None,
        }
    }

    /// Puts a marker at (x, y) of a plot. `near`: the distances in x and y in which it goes to a
    /// peak or a valley of the trace.
    pub fn place_point(&mut self, frame: MeasPlot, x: f64, y: f64, near: (f64, f64)) {
        let mut m = PointMarker { plot: Some(frame), t: y, f: x };
        if frame != MeasPlot::Waterfall {
            let away = |p| {
                let (xs, ys) = self.trace(p)?;
                Some((ys.get(nearest_index(xs, x)?)? - y).abs())
            };
            // The trace nearer to the pointer.
            let plot = match (frame, away(MeasPlot::I), away(MeasPlot::Q)) {
                (MeasPlot::I, Some(i), Some(q)) if q < i => MeasPlot::Q,
                _ => frame,
            };
            let snapped = self.trace(plot).and_then(|(xs, ys)| {
                let i = snap_index(xs, ys, x, near.0, y, near.1)?;
                xs.get(i).copied().filter(|v| (v - x).abs() <= near.0)
            });
            m = PointMarker { plot: Some(plot), ..Default::default() };
            *if frame == MeasPlot::Spectrum { &mut m.f } else { &mut m.t } = snapped.unwrap_or(x);
        }
        self.points.put(m);
    }
    /// A marker on the strongest peak of the spectrum in view that has none.
    pub fn place_peak_point(&mut self) {
        let Some(w) = &self.waterfall else { return };
        let (f, p) = (&w.spec_f, &w.spec_avg);
        if f.len() < 2 || f.len() != p.len() {
            return;
        }
        let guard = (self.freq.span() / 100.0).max(3.0 * (f[1] - f[0]).abs());
        // The marker that this one replaces is free to move; the other one keeps its peak.
        let other = self.points.at[1 - self.points.slot()];
        let taken = |v: f64| other.plot == Some(MeasPlot::Spectrum) && (other.f - v).abs() < guard;
        let free = (0..f.len()).filter(|&i| self.freq.contains(f[i]) && !taken(f[i]) && p[i].is_finite());
        let best = free.reduce(|a, b| if p[b] > p[a] { b } else { a });
        if let Some((x, y)) = best.map(|i| (f[i], p[i])) {
            self.place_point(MeasPlot::Spectrum, x, y, (0.0, 0.0));
        }
    }
}

/// " (1/dT=..., N samples)"
pub fn interval(dt: f64, fs: f64) -> String {
    let rate = if dt == 0.0 { 0.0 } else { 1.0 / dt.abs() };
    format!(" (1/dT={}, {} samples)", fmt_si(rate, "Hz", 5), (dt * fs).round() as i64)
}
