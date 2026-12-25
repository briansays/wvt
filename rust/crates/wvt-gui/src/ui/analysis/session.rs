//! The window in a session file: the "analysis" object, as the C++ program writes it.
use bstr::ByteSlice;
use wvt_common::json::Json::{self, Bool, Number};
use wvt_dsp::analysis::{next_pow2, CarrierFix, DemodMode, SymMethod, SymTrace};

use super::*;

const ROW_BITS: f64 = 4096.0;

pub(in crate::ui) fn object<const N: usize>(fields: [(&str, Json); N]) -> Json {
    Json::Object(fields.map(|(k, v)| (k.into(), v)).into())
}
pub(in crate::ui) fn t(s: &str) -> Json {
    Json::String(s.into())
}
fn int(v: i64) -> Json {
    Number(v as f64)
}
fn count(v: usize) -> Json {
    Number(v as f64)
}

/// An object to read, with the limits of each number.
pub(in crate::ui) struct From<'a>(pub(in crate::ui) &'a Json);
impl From<'_> {
    pub(in crate::ui) fn num(&self, key: &str, default: f64, lo: f64, hi: f64) -> f64 {
        let v = self.0.number(key, default);
        if v.is_finite() {
            v.clamp(lo, hi)
        } else {
            default
        }
    }
    fn int(&self, key: &str, default: i64, lo: f64, hi: f64) -> i64 {
        self.num(key, default as f64, lo, hi) as i64
    }
    fn count(&self, key: &str, default: usize, lo: f64, hi: f64) -> usize {
        self.num(key, default as f64, lo, hi) as usize
    }
    fn pow2(&self, key: &str, default: i64, lo: i64, hi: i64) -> i64 {
        (next_pow2(self.int(key, default, lo as f64, hi as f64)) as i64).clamp(lo, hi)
    }
    pub(in crate::ui) fn on(&self, key: &str, default: bool) -> bool {
        self.0.boolean(key, default)
    }
    fn one_of<T: Copy, const N: usize>(&self, key: &str, all: [T; N], name: fn(T) -> &'static str, default: T) -> T {
        let text = self.0.string(key);
        all.into_iter().find(|v| name(*v).as_bytes() == text.as_slice()).unwrap_or(default)
    }
    fn window(&self, key: &str, default: WindowType) -> WindowType {
        self.one_of(key, WindowType::ALL, WindowType::name, default)
    }
    /// 2, 4 or 8.
    fn power(&self) -> i32 {
        match self.int("power", 4, 2.0, 8.0) {
            2 => 2,
            8 => 8,
            _ => 4,
        }
    }
}

impl Analysis {
    pub fn to_json(&self, v: &Viewer) -> Json {
        let (r, l) = (&self.req, &self.look);
        let region = Region::ALL.iter().find(|a| a.0 == self.region).map_or("", |a| a.1);
        let (window, rd) = (|w: WindowType| t(w.name()), &r.rdop);
        object([
            ("open", Bool(self.open)),
            ("tab", t(self.tab.name())),
            ("region", t(region)),
            ("bookmark", count(self.bookmark)),
            ("channel", Bool(self.use_channel)),
            ("max_samples", Number(self.max_samples)),
            ("measure", object([("nfft", int(r.measure.nfft)), ("window", window(r.measure.window))])),
            (
                "spectrum",
                object([
                    ("nfft", int(r.spectrum.nfft)),
                    ("window", window(r.spectrum.window)),
                    ("overlap", Number(r.spectrum.overlap)),
                    ("max", Bool(l.max_hold)),
                    ("min", Bool(l.min_hold)),
                    ("density", Bool(r.spectrum.density)),
                    ("density_step", Number(r.spectrum.density_step_db)),
                    ("density_log", Bool(v.density_log)),
                ]),
            ),
            (
                "histogram",
                object([("bins", int(r.hist.bins)), ("show", t(l.quantity.name())), ("log", Bool(l.log_counts))]),
            ),
            (
                "constellation",
                object([
                    ("carrier", t(r.cons.carrier.name())),
                    ("manual_hz", Number(r.cons.manual_hz)),
                    ("power", int(r.cons.power.into())),
                    ("normalize", Bool(r.cons.normalize)),
                    ("symbols", Bool(l.symbols_only)),
                    ("density", Bool(l.point_density)),
                ]),
            ),
            (
                "pulses",
                object([
                    ("auto", Bool(r.pulse.auto_threshold)),
                    ("threshold_db", Number(r.pulse.threshold_db)),
                    ("hysteresis_db", Number(r.pulse.hysteresis_db)),
                    ("min_width_s", Number(r.pulse.min_width_s)),
                    ("smooth", count(r.pulse.smooth)),
                ]),
            ),
            (
                "correlation",
                object([
                    ("search", Bool(r.corr.search)),
                    ("template", t(if l.template_bookmark { "bookmark" } else { "markers" })),
                    ("template_bookmark", count(l.template)),
                    ("look_in", t(if l.search_view { "view" } else { "segment" })),
                    ("threshold", Number(r.corr.threshold)),
                ]),
            ),
            (
                "symbols",
                object([
                    ("detector", t(r.sym.method.name())),
                    ("rate", Number(r.sym.rate)),
                    ("min_rate", Number(r.sym.min_rate)),
                    ("max_rate", Number(r.sym.max_rate)),
                    ("have_t0", Bool(r.sym.t0.is_some())),
                    ("t0_s", Number(r.sym.t0.unwrap_or(0.0))),
                    ("trace", t(r.sym.trace.name())),
                    ("power", int(r.sym.power.into())),
                    ("viewer_cursors", Bool(l.viewer_cursors)),
                ]),
            ),
            (
                "cyclo",
                object([("np", int(r.cyclo.np)), ("blocks", int(r.cyclo.max_p)), ("range_db", Number(l.cyclo_range))]),
            ),
            (
                "demod",
                object([
                    ("mode", t(r.digital.mode.name())),
                    ("rate", Number(r.digital.rate)),
                    ("auto", Bool(r.digital.auto_threshold)),
                    ("threshold", Number(r.digital.threshold)),
                    ("differential", Bool(r.digital.differential)),
                    ("loop", Number(r.digital.loop_gain)),
                    ("error_plot", int(l.error_plot)),
                    ("view", t(BIT_VIEWS[l.bits])),
                    ("hex", Bool(l.bits == 1)),
                    ("invert", Bool(l.invert)),
                    ("lsb_first", Bool(l.lsb_first)),
                    ("row_bits", int(l.row_bits)),
                    ("row_offset", int(l.row_offset)),
                    ("pattern", t(&l.pattern)),
                    ("rows_at_pattern", Bool(l.rows_at_pattern)),
                    ("file", t(&l.bits_file)),
                ]),
            ),
            (
                "detect",
                object([
                    ("nfft", count(r.detect.nfft)),
                    ("window", window(r.detect.window)),
                    ("resolution_s", Number(r.detect.resolution_s)),
                    ("auto", Bool(r.detect.auto_threshold)),
                    ("threshold_db", Number(r.detect.threshold_db)),
                    ("gap_s", Number(r.detect.gap_s)),
                    ("gap_hz", Number(r.detect.gap_hz)),
                    ("min_bw_hz", Number(r.detect.min_bw_hz)),
                    ("min_duration_s", Number(r.detect.min_dur_s)),
                ]),
            ),
            (
                "phasenoise",
                object([
                    ("per_decade", int(r.phase.per_decade)),
                    ("from_hz", Number(r.phase.integrate.0)),
                    ("to_hz", Number(r.phase.integrate.1)),
                ]),
            ),
            (
                "rangedoppler",
                object([
                    ("reference", t(rd.reference.name())),
                    ("ref_pulse", count(rd.ref_pulse)),
                    ("pulses", count(rd.pulses)),
                    ("pulse_db", Number(rd.pulse_db)),
                    ("range_window", window(rd.range_window)),
                    ("doppler_window", window(rd.doppler_window)),
                    ("remove_zero", Bool(rd.remove_zero)),
                    ("delay_lo_s", Number(rd.delays.0)),
                    ("delay_hi_s", Number(rd.delays.1)),
                    ("range_db", Number(rd.range_db)),
                    ("meters", Bool(l.meters)),
                ]),
            ),
        ])
    }

    /// A part that is not there keeps its settings; a value that is not there gets its default.
    pub fn restore(&mut self, a: &Json, v: &mut Viewer) {
        if !a.is_object() {
            return;
        }
        let (r, l, d) = (&mut self.req, &mut self.look, AnaReq::default());
        let part = |key: &str| a.get(key).map(From);
        let all = From(a);
        self.open = all.on("open", false);
        self.tab = all.one_of("tab", AnaKind::ALL, AnaKind::name, AnaKind::Measure);
        let region = a.string("region");
        self.region = Region::ALL.iter().find(|n| n.1.as_bytes() == region.as_slice()).map_or(Region::View, |n| n.0);
        self.bookmark = all.count("bookmark", 0, 0.0, 1e6);
        self.use_channel = all.on("channel", true);
        self.max_samples = all.num("max_samples", 16e6, 1e4, 256e6);
        if let Some(o) = part("measure") {
            r.measure.nfft = o.pow2("nfft", d.measure.nfft, 64, 1 << 20);
            r.measure.window = o.window("window", d.measure.window);
        }
        if let Some(o) = part("spectrum") {
            r.spectrum.nfft = o.pow2("nfft", d.spectrum.nfft, 64, 1 << 20);
            r.spectrum.window = o.window("window", d.spectrum.window);
            r.spectrum.overlap = o.num("overlap", d.spectrum.overlap, 0.0, 0.95);
            (l.max_hold, l.min_hold) = (o.on("max", true), o.on("min", false));
            r.spectrum.density = o.on("density", false);
            r.spectrum.density_step_db = o.num("density_step", d.spectrum.density_step_db, 0.1, 10.0);
            v.density_log = o.on("density_log", true);
        }
        if let Some(o) = part("histogram") {
            r.hist.bins = o.int("bins", d.hist.bins, 10.0, 4096.0);
            l.quantity = o.one_of("show", HistQty::ALL, HistQty::name, HistQty::I);
            l.log_counts = o.on("log", false);
        }
        if let Some(o) = part("constellation") {
            r.cons.carrier = o.one_of("carrier", CarrierFix::ALL, CarrierFix::name, d.cons.carrier);
            r.cons.manual_hz = o.num("manual_hz", 0.0, -1e12, 1e12);
            r.cons.power = o.power();
            r.cons.normalize = o.on("normalize", true);
            (l.symbols_only, l.point_density) = (o.on("symbols", false), o.on("density", true));
        }
        if let Some(o) = part("pulses") {
            r.pulse.auto_threshold = o.on("auto", true);
            r.pulse.threshold_db = o.num("threshold_db", d.pulse.threshold_db, -300.0, 300.0);
            r.pulse.hysteresis_db = o.num("hysteresis_db", d.pulse.hysteresis_db, 0.0, 60.0);
            r.pulse.min_width_s = o.num("min_width_s", 0.0, 0.0, 1e6);
            r.pulse.smooth = o.count("smooth", 1, 1.0, 65536.0);
        }
        if let Some(o) = part("correlation") {
            r.corr.search = o.on("search", false);
            l.template_bookmark = o.0.string("template") == "bookmark";
            l.template = o.count("template_bookmark", 0, 0.0, 1e6);
            l.search_view = o.0.string("look_in") == "view";
            r.corr.threshold = o.num("threshold", d.corr.threshold, 0.05, 1.0);
        }
        if let Some(o) = part("symbols") {
            r.sym.method = o.one_of("detector", SymMethod::ALL, SymMethod::name, d.sym.method);
            r.sym.rate = o.num("rate", 0.0, 0.0, 1e12);
            r.sym.min_rate = o.num("min_rate", 0.0, 0.0, 1e12);
            r.sym.max_rate = o.num("max_rate", 0.0, 0.0, 1e12);
            r.sym.t0 = o.on("have_t0", false).then(|| o.num("t0_s", 0.0, -1e12, 1e12));
            r.sym.trace = o.one_of("trace", SymTrace::ALL, SymTrace::name, d.sym.trace);
            r.sym.power = o.power();
            l.viewer_cursors = o.on("viewer_cursors", false);
        }
        if let Some(o) = part("cyclo") {
            r.cyclo.np = o.pow2("np", d.cyclo.np, 16, 256);
            r.cyclo.max_p = o.pow2("blocks", d.cyclo.max_p, 16, 8192);
            l.cyclo_range = o.num("range_db", 40.0, 5.0, 120.0);
        }
        if let Some(o) = part("rangedoppler") {
            let rd = &mut r.rdop;
            rd.reference = o.one_of("reference", RdRef::ALL, RdRef::name, d.rdop.reference);
            rd.ref_pulse = o.count("ref_pulse", 0, 0.0, 4095.0);
            rd.pulses = o.count("pulses", d.rdop.pulses, 4.0, 4096.0);
            rd.pulse_db = o.num("pulse_db", d.rdop.pulse_db, 0.0, 200.0);
            rd.range_window = o.window("range_window", d.rdop.range_window);
            rd.doppler_window = o.window("doppler_window", d.rdop.doppler_window);
            rd.remove_zero = o.on("remove_zero", false);
            rd.delays = (o.num("delay_lo_s", 0.0, 0.0, 1e6), o.num("delay_hi_s", 0.0, 0.0, 1e6));
            rd.range_db = o.num("range_db", d.rdop.range_db, 3.0, 200.0);
            l.meters = o.on("meters", false);
        }
        if let Some(o) = part("phasenoise") {
            r.phase.per_decade = o.int("per_decade", d.phase.per_decade, 5.0, 100.0);
            r.phase.integrate = (o.num("from_hz", 0.0, 0.0, 1e12), o.num("to_hz", 0.0, 0.0, 1e12));
        }
        if let Some(o) = part("demod") {
            r.digital.mode = o.one_of("mode", DemodMode::ALL, DemodMode::name, d.digital.mode);
            r.digital.rate = o.num("rate", 0.0, 0.0, 1e12);
            r.digital.auto_threshold = o.on("auto", true);
            r.digital.threshold = o.num("threshold", 0.0, -1e12, 1e12);
            r.digital.differential = o.on("differential", false);
            r.digital.loop_gain = o.num("loop", d.digital.loop_gain, 0.0, 0.5);
            let view = o.0.string("view");
            let named = BIT_VIEWS.iter().position(|b| b.as_bytes() == view.as_slice());
            // "hex": the sessions from before the raster (issue #151).
            l.bits = named.unwrap_or(usize::from(o.on("hex", false)));
            (l.invert, l.lsb_first) = (o.on("invert", false), o.on("lsb_first", false));
            l.row_bits = o.int("row_bits", 64, 1.0, ROW_BITS);
            l.row_offset = o.int("row_offset", 0, -ROW_BITS, 1e9);
            l.pattern = o.0.string("pattern").to_str_lossy().into_owned();
            l.rows_at_pattern = o.on("rows_at_pattern", false);
            l.error_plot = o.int("error_plot", 0, 0.0, 2.0);
            let file = o.0.string("file");
            if !file.is_empty() {
                l.bits_file = file.to_str_lossy().into_owned();
            }
        }
        if let Some(o) = part("detect") {
            let p = &mut r.detect;
            p.nfft = o.pow2("nfft", d.detect.nfft as i64, 64, 1 << 16) as usize;
            p.window = o.window("window", d.detect.window);
            p.resolution_s = o.num("resolution_s", 0.0, 0.0, 1e6);
            p.auto_threshold = o.on("auto", true);
            p.threshold_db = o.num("threshold_db", d.detect.threshold_db, -300.0, 300.0);
            p.gap_s = o.num("gap_s", 0.0, 0.0, 1e6);
            p.gap_hz = o.num("gap_hz", 0.0, 0.0, 1e12);
            p.min_bw_hz = o.num("min_bw_hz", 0.0, 0.0, 1e12);
            p.min_dur_s = o.num("min_duration_s", 0.0, 0.0, 1e6);
        }
    }
}
