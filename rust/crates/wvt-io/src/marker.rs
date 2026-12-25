//! The point markers P1 and P2 (issue #80), as far as the session files need
//! them. The measurements themselves are part of `src/dsp/measure.cpp`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasPlot {
    Waterfall,
    Spectrum,
    I,
    Q,
    Am,
    Fm,
    Pm,
}

impl MeasPlot {
    const NAMES: [(MeasPlot, &'static str); 7] = [
        (Self::Waterfall, "waterfall"),
        (Self::Spectrum, "spectrum"),
        (Self::I, "i"),
        (Self::Q, "q"),
        (Self::Am, "am"),
        (Self::Fm, "fm"),
        (Self::Pm, "pm"),
    ];
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize].1
    }
    pub fn from_name(name: &[u8]) -> Option<Self> {
        Self::NAMES.iter().find(|n| n.1.as_bytes() == name).map(|n| n.0)
    }
    pub fn has_time(self) -> bool {
        self != Self::Spectrum
    }
    pub fn has_freq(self) -> bool {
        matches!(self, Self::Waterfall | Self::Spectrum)
    }
    /// The values of the two plots can be subtracted: I with Q, or the same plot.
    pub fn same_value(self, o: Self) -> bool {
        let iq = |p| matches!(p, Self::I | Self::Q);
        self == o || (iq(self) && iq(o))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PointMarker {
    /// `None`: the marker is not set.
    pub plot: Option<MeasPlot>,
    /// Seconds (time plots, waterfall).
    pub t: f64,
    /// Absolute Hz (waterfall, spectrum).
    pub f: f64,
}

#[cfg(test)]
#[test]
fn names() {
    for (p, n) in MeasPlot::NAMES {
        assert_eq!((p.name(), MeasPlot::from_name(n.as_bytes())), (n, Some(p)));
    }
    assert_eq!(MeasPlot::from_name(b""), None);
}
