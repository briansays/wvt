//! iqgen writes a synthetic IQ recording with AM, FM, PM, FSK, a chirp and noise, to try wvt.
//!
//!   iqgen out.cf32 [--fmt cf32|ci16|ci8|cu8] [--rate 2e6] [--dur 2] [--fc 100e6]
//!
//! For a name that ends with .sigmf-data it also writes the .sigmf-meta.
use std::f64::consts::{FRAC_PI_2, TAU};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::process::ExitCode;

use bstr::ByteSlice;
use num_complex::Complex;
use wvt_common::num::{fmt_g, parse_si};
use wvt_common::os;

const USAGE: &str = "usage: iqgen out_file [--fmt cf32|ci16|ci8|cu8] [--rate Hz] [--dur s] [--fc Hz]";

/// The Mersenne Twister, and with it the noise and the symbols of the C++ iqgen on macOS (the
/// distributions of libc++), so that the files can be compared.
struct Random {
    state: [u32; 624],
    at: usize,
    spare: Option<f32>,
}
impl Random {
    fn new(seed: u32) -> Random {
        let mut state = [seed; 624];
        for i in 1..624 {
            let last: u32 = state[i - 1];
            state[i] = (last ^ (last >> 30)).wrapping_mul(1_812_433_253).wrapping_add(i as u32);
        }
        Random { state, at: 624, spare: None }
    }
    fn next(&mut self) -> u32 {
        if self.at == 624 {
            for i in 0..624 {
                let y = (self.state[i] & 0x8000_0000) | (self.state[(i + 1) % 624] & 0x7fff_ffff);
                let odd = if y & 1 == 1 { 0x9908_b0df } else { 0 };
                self.state[i] = self.state[(i + 397) % 624] ^ (y >> 1) ^ odd;
            }
            self.at = 0;
        }
        let mut y = self.state[self.at];
        self.at += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }
    fn bit(&mut self) -> bool {
        self.next() & 1 == 1
    }
    /// From the normal distribution, with a deviation of 1.
    fn gauss(&mut self) -> f32 {
        if let Some(v) = self.spare.take() {
            return v;
        }
        loop {
            let mut uniform = || 2.0 * (self.next() as f32 / 4_294_967_296.0) - 1.0;
            let (u, v) = (uniform(), uniform());
            let s = u * u + v * v;
            if s > 0.0 && s <= 1.0 {
                let f = (-2.0 * s.ln() / s).sqrt();
                self.spare = Some(v * f);
                return u * f;
            }
        }
    }
}

/// The signals, one sample after the other.
struct Signals {
    rate: f64,
    fm: f64,
    fsk: f64,
    chirp: f64,
    symbol: Option<(i64, bool)>,
    random: Random,
}
impl Signals {
    fn new(rate: f64) -> Signals {
        Signals { rate, fm: 0.0, fsk: 0.0, chirp: 0.0, symbol: None, random: Random::new(1234) }
    }
    fn sample(&mut self, k: i64) -> Complex<f32> {
        let polar = Complex::<f64>::from_polar;
        let t = k as f64 / self.rate;
        // FM at +300 kHz: a tone of 1 kHz, a deviation of 50 kHz, a slow fade.
        self.fm += TAU * (300e3 + 50e3 * (TAU * 1000.0 * t).sin()) / self.rate;
        let mut s = polar(0.20 * (0.75 + 0.25 * (TAU * 0.5 * t).cos()), self.fm);
        // AM at -250 kHz: a tone of 400 Hz, a depth of 0.6.
        s += polar(0.15 * (1.0 + 0.6 * (TAU * 400.0 * t).sin()), TAU * -250e3 * t);
        // PM at -600 kHz: 2 rad at 500 Hz, and a step of 90 degrees every 20 ms.
        let step = FRAC_PI_2 * (t / 0.02).floor();
        s += polar(0.10, TAU * -600e3 * t + 2.0 * (TAU * 500.0 * t).sin() + step % TAU);
        // Bursts of 2-FSK at +650 kHz: +/-20 kHz, 5 kBd, 60 ms every 250 ms.
        if t % 0.25 < 0.06 {
            let at = (t * 5000.0) as i64;
            let one = match self.symbol {
                Some((last, one)) if last == at => one,
                _ => self.random.bit(),
            };
            self.symbol = Some((at, one));
            self.fsk += TAU * (650e3 + if one { 20e3 } else { -20e3 }) / self.rate;
            s += polar(0.12, self.fsk);
        }
        // A chirp from -900 to +900 kHz, from 1.0 to 1.4 s.
        if (1.0..1.4).contains(&t) {
            self.chirp += TAU * (-900e3 + 1.8e6 / 0.4 * (t - 1.0)) / self.rate;
            s += polar(0.08, self.chirp);
        }
        // A weak tone at +100 kHz.
        s += polar(0.003, TAU * 100e3 * t);
        let re = s.re as f32 + 0.0015 * self.random.gauss();
        Complex::new(re, s.im as f32 + 0.0015 * self.random.gauss())
    }
}

#[derive(Clone, Copy)]
enum Format {
    Cf32,
    Ci16,
    Ci8,
    Cu8,
}
impl Format {
    const ALL: [(&'static str, &'static str, Format); 4] = [
        ("cf32", "cf32_le", Format::Cf32),
        ("ci16", "ci16_le", Format::Ci16),
        ("ci8", "ci8", Format::Ci8),
        ("cu8", "cu8", Format::Cu8),
    ];
    fn write(self, to: &mut impl Write, v: f32) -> io::Result<()> {
        let x = v.clamp(-1.0, 1.0);
        match self {
            Format::Cf32 => to.write_all(&v.to_le_bytes()),
            Format::Ci16 => to.write_all(&((x * 32767.0).round() as i16).to_le_bytes()),
            Format::Ci8 => to.write_all(&((x * 127.0).round() as i8).to_le_bytes()),
            Format::Cu8 => to.write_all(&[(x * 127.5 + 127.5).round() as u8]),
        }
    }
}

struct Options {
    out: OsString,
    format: (&'static str, &'static str, Format),
    rate: f64,
    seconds: f64,
    fc: f64,
}
fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options, String> {
    let out = args.next().ok_or(USAGE)?;
    let name = out.to_string_lossy().into_owned();
    if name == "--help" || name == "-h" {
        return Err(USAGE.into());
    }
    let find = |n: &str| Format::ALL.into_iter().find(|f| f.0 == n);
    let mut o = Options { out, format: Format::ALL[0], rate: 2e6, seconds: 2.0, fc: 100e6 };
    while let Some(option) = args.next() {
        let option = option.to_string_lossy().into_owned();
        let value = args.next().ok_or_else(|| format!("{option} needs a value\n{USAGE}"))?;
        let value = value.to_string_lossy();
        let bad = || format!("{option} {value} is not possible\n{USAGE}");
        let number = |least: f64| parse_si(value.as_bytes()).filter(|v| *v >= least).ok_or_else(bad);
        match option.as_str() {
            "--fmt" => o.format = find(&value).ok_or_else(bad)?,
            "--rate" => o.rate = number(1.0)?,
            "--dur" => o.seconds = number(0.0)?,
            "--fc" => o.fc = number(f64::MIN)?,
            _ => return Err(format!("unknown option {option}\n{USAGE}")),
        }
    }
    for (end, format) in [(".cs8", "ci8"), (".cu8", "cu8"), (".cs16", "ci16")] {
        if name.len() > end.len() && name.ends_with(end) {
            o.format = find(format).unwrap_or(o.format);
        }
    }
    Ok(o)
}

fn write(o: &Options) -> io::Result<i64> {
    let n = (o.rate * o.seconds) as i64;
    let mut file = BufWriter::with_capacity(1 << 18, File::create(&o.out)?);
    let mut signals = Signals::new(o.rate);
    for k in 0..n {
        let s = signals.sample(k);
        o.format.2.write(&mut file, s.re)?;
        o.format.2.write(&mut file, s.im)?;
    }
    file.flush()?;
    let data = os::from_path(o.out.as_ref());
    if let Some(stem) = data.as_bstr().strip_suffix(b".sigmf-data").filter(|s| !s.is_empty()) {
        let text = format!(
            "{{\n  \"global\": {{\"core:datatype\": \"{}\", \"core:sample_rate\": {:.0}, \"core:version\": \"1.0.0\"}},\n  \
             \"captures\": [{{\"core:sample_start\": 0, \"core:frequency\": {:.0}}}],\n  \"annotations\": []\n}}\n",
            o.format.1, o.rate, o.fc
        );
        std::fs::write(os::to_path(&[stem, b".sigmf-meta"].concat()), text)?;
    }
    Ok(n)
}

fn main() -> ExitCode {
    let o = match parse(std::env::args_os().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let to = o.out.to_string_lossy();
    match write(&o) {
        Ok(n) => {
            let (rate, seconds) = (fmt_g(o.rate, 3), fmt_g(o.seconds, 3));
            println!("wrote {n} samples ({}, {rate} Sps, {seconds} s) to {to}", o.format.0);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("iqgen: {to}: {}", os::error_text(&e));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_numbers_of_the_standard() {
        // The 10000th number of std::mt19937 with its default seed, from the C++ standard.
        let mut r = Random::new(5489);
        assert_eq!((0..10_000).map(|_| r.next()).last(), Some(4_123_659_995));
    }
    #[test]
    fn options() {
        let parse = |a: &[&str]| parse(a.iter().map(OsString::from));
        let o = parse(&["a.sigmf-data", "--fmt", "ci16", "--rate", "1e6", "--dur", "0.5"]).ok().unwrap();
        assert_eq!((o.format.0, o.rate, o.seconds, o.fc), ("ci16", 1e6, 0.5, 100e6));
        assert_eq!(parse(&["a.cs16"]).ok().unwrap().format.0, "ci16");
        for bad in [&[][..], &["a", "--fmt"], &["a", "--fmt", "x"], &["a", "--rate", "0"], &["a", "--what", "1"]] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
