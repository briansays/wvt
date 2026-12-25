//! A range of values on an axis, and the texts of its ticks.
use wvt_common::num::fmt_si;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub min: f64,
    pub max: f64,
}
impl View {
    pub fn new(min: f64, max: f64) -> View {
        View { min, max }
    }
    pub fn span(self) -> f64 {
        self.max - self.min
    }
    pub fn mid(self) -> f64 {
        (self.min + self.max) / 2.0
    }
    pub fn contains(self, v: f64) -> bool {
        v >= self.min && v <= self.max
    }
    pub fn shift(self, d: f64) -> View {
        View { min: self.min + d, max: self.max + d }
    }
    /// Zooms around `at`: a factor below 1 shows less.
    pub fn zoom(self, at: f64, factor: f64) -> View {
        View { min: at + (self.min - at) * factor, max: at + (self.max - at) * factor }
    }
    /// Inside `limits`: a pan keeps its span and stops at the edge. At least `min_span` wide.
    pub fn inside(self, limits: View, min_span: f64) -> View {
        let half = min_span / 2.0;
        let v = if self.span() < 2.0 * half { View::new(self.mid() - half, self.mid() + half) } else { self };
        if v.span() >= limits.span() {
            let least = min_span.min(limits.span());
            View::new(v.min.clamp(limits.min, limits.max - least), v.max.clamp(limits.min + least, limits.max))
        } else if v.min < limits.min {
            v.shift(limits.min - v.min)
        } else if v.max > limits.max {
            v.shift(limits.max - v.max)
        } else {
            v
        }
    }
    /// The range of the finite values, with a margin of 4 % on both sides (ImPlot's fit with
    /// the padding of wvt).
    pub fn fit(values: impl IntoIterator<Item = f64>) -> Option<View> {
        let none = View::new(f64::INFINITY, f64::NEG_INFINITY);
        let v = values.into_iter().filter(|v| v.is_finite()).fold(none, |r, v| View::new(r.min.min(v), r.max.max(v)));
        if v.min > v.max {
            None
        } else if v.span() == 0.0 {
            Some(View::new(v.min - 0.5, v.max + 0.5))
        } else {
            Some(View::new(v.min - v.span() * 0.04, v.max + v.span() * 0.04))
        }
    }
}

const PREFIXES: [(f64, &str); 9] =
    [(1e12, "T"), (1e9, "G"), (1e6, "M"), (1e3, "k"), (1.0, ""), (1e-3, "m"), (1e-6, "u"), (1e-9, "n"), (1e-12, "p")];

/// How the values of an axis are written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    /// One SI prefix for all ticks, and the digits of their step. `offset` is taken off.
    Si {
        unit: &'static str,
        offset: f64,
    },
    /// An SI prefix for each value.
    Value(&'static str),
    Plain,
    /// The axis has the base-10 logarithms of the values, which have this unit or none.
    Log(&'static str),
}

impl Format {
    /// `step`: between the ticks.
    pub fn text(self, value: f64, axis: View, step: f64) -> String {
        match self {
            Format::Plain => fmt_si_free(value),
            Format::Log("") => wvt_common::num::fmt_g(10f64.powf(value), 3),
            Format::Log(unit) => fmt_si(10f64.powf(value), unit, 3),
            Format::Value(unit) => fmt_si(value, unit, 4),
            Format::Si { unit, offset } => {
                let largest = (axis.min - offset).abs().max((axis.max - offset).abs());
                let known = largest > 0.0 && largest.is_finite();
                let fits = |p: &&(f64, &str)| largest >= p.0 * 0.999_999_9;
                let &(scale, prefix) =
                    if known { PREFIXES.iter().find(fits).unwrap_or(&PREFIXES[8]) } else { &PREFIXES[4] };
                // Steps are 1, 2 or 5 times a power of ten.
                let digits = -((step / scale).log10() + 1e-9).floor();
                let digits = if digits.is_finite() { digits.clamp(0.0, 9.0) as usize } else { 0 };
                let v = (value - offset) / scale;
                let v = if v.abs() < 0.5 * 10f64.powi(-(digits as i32)) { 0.0 } else { v };
                format!("{v:.digits$} {prefix}{unit}")
            }
        }
    }
    /// Whole powers of ten are enough ticks.
    fn decades(self, axis: View) -> bool {
        matches!(self, Format::Log(_)) && axis.span() >= 1.0
    }
    fn offset(self) -> f64 {
        if let Format::Si { offset, .. } = self {
            offset
        } else {
            0.0
        }
    }
}
/// A tick without a unit; the sums of steps are not exact.
fn fmt_si_free(v: f64) -> String {
    wvt_common::num::fmt_g(if v.abs() < 1e-12 { 0.0 } else { v }, 6)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ticks {
    pub at: Vec<f64>,
    /// Between them.
    pub step: f64,
}

/// 1, 2 or 5 times a power of ten, and not below `least`.
fn step_from(least: f64) -> f64 {
    let power = 10f64.powf(least.log10().floor());
    [1.0, 2.0, 5.0].into_iter().map(|k| k * power).find(|s| *s >= least).unwrap_or(10.0 * power)
}

fn multiples(lo: f64, hi: f64, step: f64) -> impl Iterator<Item = f64> {
    let first = (lo / step - 1e-9).ceil();
    (0..64).map(move |i| (first + f64::from(i)) * step).take_while(move |v| *v <= hi + step * 1e-9)
}

/// Ticks for an x axis of `width` points: round values as far apart as their labels need, and no
/// label far over the end of the axis. `text_width` measures a label, `em` is the font size.
pub fn x_ticks(axis: View, format: Format, width: f32, em: f32, text_width: impl Fn(&str) -> f32) -> Ticks {
    let (span, width) = (axis.span(), f64::from(width));
    if !(span > 0.0 && span.is_finite() && width >= 1.0) {
        return Ticks::default();
    }
    let label = |step: f64| {
        let ends = [axis.min, axis.max, axis.mid()];
        ends.into_iter().map(|v| text_width(&format.text(v, axis, step))).fold(0.0, f32::max)
    };
    // The smallest step with room for its labels.
    let fits = |s: &f64| s / span * width >= f64::from(label(*s) + 0.8 * em);
    let least = if format.decades(axis) { 1.0 } else { step_from(span / 100.0) };
    let steps = std::iter::successors(Some(least), |s| Some(step_from(s * 1.5)));
    let step = steps.take_while(|s| *s < span).find(fits).unwrap_or_else(|| step_from(span / 2.0));
    // Beside the axis there is a little room.
    let margin = span * f64::from((label(step) * 0.5 - em * 1.6).max(0.0)) / width;
    let offset = format.offset();
    let (lo, hi) = (axis.min + margin, axis.max - margin);
    let mut ticks: Vec<f64> = multiples(lo - offset, hi - offset, step).map(|v| v + offset).collect();
    // Too narrow for this step: one label, at the round value nearest the middle.
    if ticks.is_empty() {
        let round = |k: i32| {
            let s = step * 10f64.powi(-k);
            (((axis.mid() - offset) / s).round() * s + offset, s)
        };
        let (v, s) = (0..7).map(round).find(|(v, _)| *v >= lo && *v <= hi).unwrap_or((axis.mid(), step));
        ticks.push(v);
        return Ticks { at: ticks, step: s };
    }
    Ticks { at: ticks, step }
}

/// Ticks for a y axis of `height` points.
pub fn y_ticks(axis: View, format: Format, height: f32, em: f32) -> Ticks {
    if !(axis.span() > 0.0 && axis.span().is_finite() && height >= 1.0) {
        return Ticks::default();
    }
    let step = |lines: f32| step_from(axis.span() * f64::from(em * lines / height));
    // One label is no scale: then they can be closer together.
    let wide = step(1.5);
    let step = if multiples(axis.min, axis.max, wide).nth(1).is_some() { wide } else { step(1.15) };
    // Whole powers of ten, when there is one.
    let step = if format.decades(axis) { step.max(1.0) } else { step };
    Ticks { at: multiples(axis.min, axis.max, step).collect(), step }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        let hz = Format::Si { unit: "Hz", offset: 0.0 };
        let axis = View::new(98.8e6, 101.2e6);
        assert_eq!(hz.text(100e6, axis, 0.2e6), "100.0 MHz");
        assert_eq!(hz.text(99.2e6, axis, 0.2e6), "99.2 MHz");
        let relative = Format::Si { unit: "Hz", offset: 100e6 };
        assert_eq!(relative.text(99.5e6, axis, 0.5e6), "-0.5 MHz");
        assert_eq!(relative.text(100e6 - 1e-3, axis, 0.5e6), "0.0 MHz");
        let s = Format::Si { unit: "s", offset: 0.0 };
        assert_eq!(s.text(0.0125, View::new(0.0, 0.02), 0.5e-3), "12.5 ms");
        assert_eq!(s.text(0.0, View::new(0.0, 0.0), 0.0), "0 s");
        assert_eq!(Format::Plain.text(-0.30000000000000004, axis, 0.1), "-0.3");
    }

    #[test]
    fn ticks() {
        let hz = Format::Si { unit: "Hz", offset: 0.0 };
        let wide = |s: &str| s.len() as f32 * 8.0;
        let axis = View::new(98.8e6, 101.2e6);
        let t = x_ticks(axis, hz, 800.0, 15.0, wide);
        let texts: Vec<_> = t.at.iter().map(|v| hz.text(*v, axis, t.step)).collect();
        assert_eq!(texts, ["99.0 MHz", "99.5 MHz", "100.0 MHz", "100.5 MHz", "101.0 MHz"]);
        assert_eq!(x_ticks(axis, hz, 60.0, 15.0, wide).at.len(), 1, "a narrow plot has one label");
        let t = x_ticks(View::new(0.5, 0.5061), Format::Si { unit: "s", offset: 0.0 }, 800.0, 15.0, |_| 30.0);
        assert_eq!(t.at[0], 0.5, "a tick on the edge");
        assert!(x_ticks(View::new(1.0, 1.0), hz, 800.0, 15.0, wide).at.is_empty());
        // Round after the offset.
        let t = x_ticks(View::new(98.83e6, 101.23e6), Format::Si { unit: "Hz", offset: 100.03e6 }, 800.0, 15.0, wide);
        assert!(t.at.iter().any(|v| (v - 100.03e6).abs() < 1.0), "{t:?}");
        assert_eq!(y_ticks(View::new(0.7, 9.2), Format::Plain, 80.0, 15.0).at, [2.0, 4.0, 6.0, 8.0]);
        assert_eq!(
            y_ticks(View::new(-95.0, -15.0), Format::Plain, 330.0, 15.0).at,
            [-90.0, -80.0, -70.0, -60.0, -50.0, -40.0, -30.0, -20.0]
        );
    }

    /// Whatever the size of the plot, no two labels are the same.
    #[test]
    fn labels_differ() {
        for format in [Format::Si { unit: "s", offset: 0.0 }, Format::Si { unit: "Hz", offset: 915e6 }] {
            for (lo, span) in [(0.0, 2.0), (1.25, 0.013), (-0.8e6, 1.7e6), (0.0, 7e-5), (99.0, 3600.0)] {
                let lo = lo + format.offset();
                let axis = View::new(lo, lo + span);
                for size in [40.0, 150.0, 500.0, 1400.0, 3000.0] {
                    for t in
                        [x_ticks(axis, format, size, 15.0, |s| s.len() as f32 * 8.0), y_ticks(axis, format, size, 15.0)]
                    {
                        let mut texts: Vec<_> = t.at.iter().map(|v| format.text(*v, axis, t.step)).collect();
                        let all = texts.len();
                        texts.dedup();
                        assert_eq!(texts.len(), all, "{format:?} {axis:?} {size}: {texts:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn inside() {
        let limits = View::new(0.0, 100.0);
        assert_eq!(View::new(-10.0, 20.0).inside(limits, 1.0), View::new(0.0, 30.0));
        assert_eq!(View::new(90.0, 120.0).inside(limits, 1.0), View::new(70.0, 100.0));
        assert_eq!(View::new(-10.0, 500.0).inside(limits, 1.0), limits);
        assert_eq!(View::new(20.0, 130.0).inside(limits, 1.0), View::new(20.0, 100.0), "too long: cut");
        assert_eq!(View::new(20.0, 130.0).inside(View::new(0.0, 0.5), 4.0), View::new(0.0, 0.5));
        assert_eq!(View::new(50.0, 50.1).inside(limits, 4.0), View::new(48.05, 52.05));
        assert_eq!(View::fit([1.0, f64::NAN, 2.0]), Some(View::new(0.96, 2.04)));
        assert_eq!(View::fit([3.0]), Some(View::new(2.5, 3.5)));
        assert_eq!(View::fit([]), None);
    }
}
