//! The message format between C++ and Rust: the fields of a struct one after
//! the other, little-endian, without names or padding. `rust/cpp/wire.h` is
//! the other side; the fields must be in the same order there. Every NaN is
//! written the same way, so that equal messages have equal bytes.
use bstr::BString;
use wvt_common::json::Json;
use wvt_io::bluefile::{Header, Keyword};
use wvt_io::format::{FormatParams, SampleFormat};
use wvt_io::marker::{MeasPlot, PointMarker};
use wvt_io::meta::{FileMeta, SigmfAnnotation};
use wvt_io::session::{Bookmark, Session};
use wvt_siggen::params::*;

/// The rest of a message.
pub struct In<'a>(pub &'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    pub fn get<T: Wire>(&mut self) -> Option<T> {
        T::get(self)
    }
}

pub trait Wire: Sized {
    fn put(&self, o: &mut Vec<u8>);
    /// `None`: the message is too short or a value is not valid.
    fn get(i: &mut In) -> Option<Self>;
}

impl Wire for bool {
    fn put(&self, o: &mut Vec<u8>) {
        o.push(u8::from(*self));
    }
    fn get(i: &mut In) -> Option<Self> {
        Some(i.take(1)?[0] != 0)
    }
}
impl Wire for f64 {
    fn put(&self, o: &mut Vec<u8>) {
        let bits = if self.is_nan() { 0x7ff8 << 48 } else { self.to_bits() };
        o.extend_from_slice(&bits.to_le_bytes());
    }
    fn get(i: &mut In) -> Option<Self> {
        Some(f64::from_le_bytes(i.take(8)?.try_into().ok()?))
    }
}
/// Every whole number is an i64.
macro_rules! wire_int {
    ($($t:ty),*) => { $(
        impl Wire for $t {
            fn put(&self, o: &mut Vec<u8>) {
                o.extend_from_slice(&(*self as i64).to_le_bytes());
            }
            fn get(i: &mut In) -> Option<Self> {
                Some(i64::from_le_bytes(i.take(8)?.try_into().ok()?) as $t)
            }
        }
    )* };
}
wire_int!(u8, u16, i32, u32, i64, u64, usize);

impl Wire for BString {
    fn put(&self, o: &mut Vec<u8>) {
        self.len().put(o);
        o.extend_from_slice(self);
    }
    fn get(i: &mut In) -> Option<Self> {
        let n = i.get()?;
        Some(i.take(n)?.into())
    }
}
impl Wire for String {
    fn put(&self, o: &mut Vec<u8>) {
        self.len().put(o);
        o.extend_from_slice(self.as_bytes());
    }
    fn get(i: &mut In) -> Option<Self> {
        Some(i.get::<BString>()?.to_string())
    }
}
impl<T: Wire> Wire for Vec<T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.len().put(o);
        self.iter().for_each(|v| v.put(o));
    }
    fn get(i: &mut In) -> Option<Self> {
        let n: usize = i.get()?;
        (0..n).map(|_| i.get()).collect()
    }
}
/// Without a count.
impl<T: Wire, const N: usize> Wire for [T; N] {
    fn put(&self, o: &mut Vec<u8>) {
        self.iter().for_each(|v| v.put(o));
    }
    fn get(i: &mut In) -> Option<Self> {
        (0..N).map(|_| i.get()).collect::<Option<Vec<T>>>()?.try_into().ok()
    }
}
macro_rules! wire_tuple {
    ($($t:ident $n:tt),*) => {
        impl<$($t: Wire),*> Wire for ($($t,)*) {
            fn put(&self, o: &mut Vec<u8>) {
                $( self.$n.put(o); )*
            }
            fn get(i: &mut In) -> Option<Self> {
                Some(($( i.get::<$t>()?, )*))
            }
        }
    };
}
wire_tuple!(A 0, B 1);
wire_tuple!(A 0, B 1, C 2);
wire_tuple!(A 0, B 1, C 2, D 3);

impl Wire for Json {
    fn put(&self, o: &mut Vec<u8>) {
        match self {
            Json::Null => o.push(0),
            Json::Bool(b) => {
                o.push(1);
                b.put(o);
            }
            Json::Number(n) => {
                o.push(2);
                n.put(o);
            }
            Json::String(s) => {
                o.push(3);
                s.put(o);
            }
            Json::Array(a) => {
                o.push(4);
                a.put(o);
            }
            Json::Object(m) => {
                o.push(5);
                m.put(o);
            }
        }
    }
    fn get(i: &mut In) -> Option<Self> {
        Some(match i.take(1)?[0] {
            0 => Json::Null,
            1 => Json::Bool(i.get()?),
            2 => Json::Number(i.get()?),
            3 => Json::String(i.get()?),
            4 => Json::Array(i.get()?),
            5 => Json::Object(i.get()?),
            _ => return None,
        })
    }
}

/// An enum as its place in the list, which is its number in C++.
macro_rules! wire_enum {
    ($t:ty: $($v:ident),*) => {
        impl Wire for $t {
            fn put(&self, o: &mut Vec<u8>) {
                (*self as i32).put(o);
            }
            fn get(i: &mut In) -> Option<Self> {
                [$( <$t>::$v ),*].get(i.get::<usize>()?).copied()
            }
        }
    };
}
pub(crate) use wire_enum;
wire_enum!(SampleFormat: Cf32, Ci16, Ci8, Cu8, Cf64, Ci32);
wire_enum!(GenMode: Cw, Pulsed, Playback, Chain);
wire_enum!(EdgeShape: Rect, Linear, RaisedCos, Gaussian);
wire_enum!(PriPattern: Fixed, Stagger, Jitter);
wire_enum!(IntraMod: None, LfmUp, LfmDown, LfmTriangle, Barker);
wire_enum!(SweepShape: Off, RampUp, RampDown, Triangle, Stepped);
wire_enum!(MeasPlot: Waterfall, Spectrum, I, Q, Am, Fm, Pm);

macro_rules! wire_struct {
    ($t:ident { $($f:ident),* $(,)? }) => {
        impl Wire for $t {
            fn put(&self, o: &mut Vec<u8>) {
                $( self.$f.put(o); )*
            }
            fn get(i: &mut In) -> Option<Self> {
                $( let $f = i.get()?; )*
                Some($t { $($f),* })
            }
        }
    };
}
#[rustfmt::skip]
wire_struct!(FormatParams { fmt, header_bytes, swap_iq, big_endian });
#[rustfmt::skip]
wire_struct!(Keyword { tag, kind, text, num });
#[rustfmt::skip]
wire_struct!(Header {
    head_big_endian, data_big_endian, detached, ext_start, ext_size, data_start, data_size, kind, format, timecode,
    xstart, xdelta, xunits, subsize, ystart, ydelta, yunits, main_keywords, keywords,
});
#[rustfmt::skip]
wire_struct!(Bookmark { name, t0, t1 });
#[rustfmt::skip]
wire_struct!(Session {
    file, file_rel, fp, rate, fc, seg0, seg1, t0, t1, f0, f1, rel_freq, nfft, window, overlap_pct, avg, max_rows,
    max_cols, db_min, db_max, auto_db, colormap, show_peak, left_frac, spec_frac, plot_h, show_overview, show_iq,
    show_am, show_fm, show_pm, show_annotations, auto_y, chan_enable, chan_offset, chan_bw, taps, decim, am_mode,
    am_smooth, fm_smooth, pm_mode, pm_smooth, fm_relative, pm_degrees, squelch, squelch_db, t_markers, f_markers, tm1,
    tm2, fm1, fm2, points, pt, bookmarks, analysis, suppress,
});
#[rustfmt::skip]
wire_struct!(ChainItem { path, fp, file_rate, start, len, offset, keep_level, amp_db, repeats, gap_after });
#[rustfmt::skip]
wire_struct!(WaveformParams {
    mode, rate, fc, offset, amp_db, phase_deg, drift_hz_per_sec, f_sweep, f_from, f_to, sweep_period, f_step, f_dwell,
    a_sweep, a_from, a_to, pri, pw, edge, rise, fall, pri_pattern, stagger, jitter_pct, seed, burst_pulses, burst_gap,
    start_delay, intra, chirp_bw, barker_len, play_path, play_fp, play_rate, play_start, play_len, play_loop, play_gap,
    chain, chain_loops, noise, snr_db, dc_i, dc_q, iq_gain_db, iq_phase_deg, linewidth,
});

/// The rest has another shape in C++: "not set" is a value or a flag there.
impl Wire for PointMarker {
    fn put(&self, o: &mut Vec<u8>) {
        self.plot.map_or(0, |p| p as i32 + 1).put(o);
        (self.t, self.f).put(o);
    }
    fn get(i: &mut In) -> Option<Self> {
        let plot = match i.get::<i64>()? {
            0 => None,
            n => Some(MeasPlot::get(&mut In(&(n - 1).to_le_bytes()))?),
        };
        Some(PointMarker { plot, t: i.get()?, f: i.get()? })
    }
}
impl Wire for SigmfAnnotation {
    fn put(&self, o: &mut Vec<u8>) {
        (self.start, self.count.unwrap_or(-1)).put(o);
        self.band.unwrap_or((f64::NAN, f64::NAN)).put(o);
        [&self.label, &self.comment, &self.generator].iter().for_each(|s| s.put(o));
    }
    fn get(i: &mut In) -> Option<Self> {
        let (start, count) = i.get::<(i64, i64)>()?;
        let (lo, hi) = i.get::<(f64, f64)>()?;
        Some(SigmfAnnotation {
            start,
            count: (count >= 0).then_some(count),
            band: (lo.is_finite() && hi.is_finite()).then_some((lo, hi)),
            label: i.get()?,
            comment: i.get()?,
            generator: i.get()?,
        })
    }
}
/// A flag and the value; without the flag the value is the default.
fn put_flagged<T: Wire + Copy + Default>(v: Option<T>, o: &mut Vec<u8>) {
    (v.is_some(), v.unwrap_or_default()).put(o);
}
fn get_flagged<T: Wire>(i: &mut In) -> Option<Option<T>> {
    let (have, v) = i.get::<(bool, T)>()?;
    Some(have.then_some(v))
}
impl Wire for FileMeta {
    fn put(&self, o: &mut Vec<u8>) {
        self.data_path.put(o);
        put_flagged(self.format, o);
        put_flagged(self.rate, o);
        put_flagged(self.fc, o);
        (self.start_time, self.header_bytes).put(o);
        self.source.put(o);
        self.bad_type.put(o);
        self.unreadable.put(o);
        self.annotations.put(o);
        self.annotations_dropped.put(o);
    }
    fn get(i: &mut In) -> Option<Self> {
        Some(FileMeta {
            data_path: i.get()?,
            format: get_flagged(i)?,
            rate: get_flagged(i)?,
            fc: get_flagged(i)?,
            start_time: i.get()?,
            header_bytes: i.get()?,
            source: i.get()?,
            bad_type: i.get()?,
            unreadable: i.get()?,
            annotations: i.get()?,
            annotations_dropped: i.get()?,
        })
    }
}
