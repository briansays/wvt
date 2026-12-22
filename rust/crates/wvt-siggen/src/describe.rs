//! The parameters as one line for people, and as JSON for the SigMF metadata.
use bstr::{BString, ByteSlice};
use wvt_common::num::{fmt_f, fmt_g, fmt_si};
use wvt_common::{json, os};
use wvt_io::format::FormatParams;

use crate::params::*;

fn si(v: f64, unit: &str) -> String {
    fmt_si(v, unit, 6)
}

impl WaveformParams {
    /// "pulsed, PRI 1 ms, PW 10 us, LFM up-chirp 1 MHz, -6.0 dBFS".
    pub fn describe(&self) -> String {
        let p = self;
        let noise = if p.noise { format!(", SNR {} dB", fmt_g(p.snr_db, 12)) } else { String::new() };
        let from_to = || format!("{} to {}", si(p.f_from, "Hz"), si(p.f_to, "Hz"));
        let shape = p.f_sweep.name().to_lowercase();
        let mut s = match p.mode {
            GenMode::Cw => match p.f_sweep {
                SweepShape::Off => {
                    let drift = format!(", drift {}", si(p.drift_hz_per_sec, "Hz/s"));
                    let drift = if p.drift_hz_per_sec != 0.0 { &drift } else { "" };
                    format!("CW, offset {}{drift}", si(p.offset, "Hz"))
                }
                SweepShape::Stepped => format!(
                    "CW stepped {} by {}, {} dwell ({} steps)",
                    from_to(),
                    si(p.f_step, "Hz"),
                    si(p.f_dwell, "s"),
                    p.sweep_steps()
                ),
                _ => format!("CW sweep {}, {shape} {}", from_to(), si(p.sweep_period, "s")),
            },
            GenMode::Chain => {
                let plural = |n: usize| if n == 1 { "" } else { "s" };
                let passes = match p.chain_loops {
                    1 => ", 1 pass".into(),
                    n if n > 0 => format!(", {n} passes"),
                    _ => ", looped".to_string(),
                };
                let n = p.chain.len();
                return format!("chain of {n} recording{}{passes}{noise}", plural(n));
            }
            GenMode::Playback => p.describe_playback(),
            GenMode::Pulsed => {
                let place = match p.f_sweep {
                    SweepShape::Off => format!(", offset {}", si(p.offset, "Hz")),
                    SweepShape::Stepped => {
                        format!(", stepped {} by {}, {} dwell", from_to(), si(p.f_step, "Hz"), si(p.f_dwell, "s"))
                    }
                    _ => format!(", sweep {} {shape} {}", from_to(), si(p.sweep_period, "s")),
                };
                p.describe_pulses() + &place
            }
        };
        if p.sweeping() && p.a_sweep != SweepShape::Off {
            let shape = p.a_sweep.name().to_lowercase();
            s += &format!(", level {} to {} dBFS {shape}", fmt_f(p.a_from, 1), fmt_f(p.a_to, 1));
            if p.f_sweep == SweepShape::Off {
                s += &format!(" {}", si(p.sweep_period, "s"));
            }
        } else {
            s += &format!(", {} dBFS", fmt_f(p.amp_db, 1));
        }
        s + &noise
    }

    fn describe_playback(&self) -> String {
        let p = self;
        let mut s = format!("playback of {}", os::base_name(&p.play_path).to_str_lossy());
        if p.play_start > 0.0 || p.play_len > 0.0 {
            let end = if p.play_len > 0.0 { format!("for {}", si(p.play_len, "s")) } else { "to the end".into() };
            s += &format!(" from {} {end}", si(p.play_start, "s"));
        }
        let rate = p.play_file_rate();
        if (rate - p.rate).abs() > 1e-9 * p.rate {
            s += &format!(", resampled from {}", si(rate, "S/s"));
        }
        s += &match (p.play_loop, p.play_gap > 0.0) {
            (false, _) => ", once".into(),
            (true, true) => format!(", repeated after {} gaps", si(p.play_gap, "s")),
            (true, false) => ", looped".to_string(),
        };
        s + &format!(", offset {}", si(p.offset, "Hz"))
    }

    fn describe_pulses(&self) -> String {
        let p = self;
        let mut s = match p.pri_pattern {
            PriPattern::Fixed => format!("pulsed, PRI {}", si(p.pri, "s")),
            PriPattern::Jitter => format!("pulsed, PRI {} +-{}%", si(p.pri, "s"), fmt_g(p.jitter_pct, 3)),
            PriPattern::Stagger => {
                let all: Vec<String> = p.stagger.iter().map(|&v| si(v, "s")).collect();
                let space = if all.is_empty() { "" } else { " " };
                format!("pulsed, PRI stagger{space}{}", all.join("/"))
            }
        };
        s += &format!(", PW {}, duty {}%", si(p.pw, "s"), fmt_g(100.0 * p.pw / p.mean_pri(), 3));
        if p.burst_pulses > 0 {
            s += &format!(", bursts of {}", p.burst_pulses);
        }
        match p.intra {
            IntraMod::None => {}
            IntraMod::Barker => s += &format!(", Barker-{}", p.barker_len),
            m => s += &format!(", {} {}", m.name(), si(p.chirp_bw, "Hz")),
        }
        s
    }

    /// As a JSON object.
    pub fn to_json(&self) -> BString {
        let p = self;
        let mut o = Obj::default();
        let mode = match p.mode {
            GenMode::Cw => "cw",
            GenMode::Pulsed => "pulsed",
            GenMode::Playback => "playback",
            GenMode::Chain => "chain",
        };
        o.text("mode", mode);
        if p.mode != GenMode::Chain {
            // (Each item of a chain has its own.)
            o.num("offset_hz", p.offset);
            o.num("amplitude_dbfs", p.amp_db);
        }
        o.num("phase_deg", p.phase_deg);
        if p.sweeping() {
            o.add("sweep", p.sweep_json().close());
        }
        match p.mode {
            GenMode::Cw => o.num("drift_hz_per_s", p.drift_hz_per_sec),
            GenMode::Chain => {
                let items: Vec<BString> = p.chain.iter().map(|c| p.item_json(c)).collect();
                o.add("chain", [b"[".as_slice(), &bstr::join(", ", items), b"]"].concat());
                o.add("loops", p.chain_loops.to_string());
                o.num("start_delay_s", p.start_delay);
            }
            GenMode::Playback => {
                o.add("source_file", json::quote(&p.play_path));
                o.text("source_datatype", &datatype(&p.play_fp));
                o.num("source_rate_hz", p.play_file_rate());
                o.num("segment_start_s", p.play_start);
                o.num("segment_length_s", p.play_len);
                o.add("loop", p.play_loop.to_string());
                o.num("repeat_gap_s", p.play_gap);
                o.num("start_delay_s", p.start_delay);
            }
            GenMode::Pulsed => p.pulse_json(&mut o),
        }
        if p.noise {
            o.num("snr_db", p.snr_db);
        }
        if p.dc_i != 0.0 || p.dc_q != 0.0 {
            o.add("dc_offset", format!("[{}, {}]", json::number(p.dc_i), json::number(p.dc_q)));
        }
        for (key, v) in [("iq_gain_db", p.iq_gain_db), ("iq_phase_deg", p.iq_phase_deg), ("linewidth_hz", p.linewidth)]
        {
            if v != 0.0 {
                o.num(key, v);
            }
        }
        o.close().into()
    }

    fn sweep_json(&self) -> Obj {
        let p = self;
        let mut o = Obj::default();
        o.num("period_s", p.sweep_samples() as f64 / p.rate);
        if p.f_sweep != SweepShape::Off {
            o.text("frequency", &p.f_sweep.name().to_lowercase());
            o.num("from_hz", p.f_from);
            o.num("to_hz", p.f_to);
            if p.f_sweep == SweepShape::Stepped {
                o.num("step_hz", p.f_step);
                o.num("dwell_s", p.f_dwell);
            }
        }
        if p.a_sweep != SweepShape::Off {
            o.text("level", &p.a_sweep.name().to_lowercase());
            o.num("from_dbfs", p.a_from);
            o.num("to_dbfs", p.a_to);
        }
        if p.mode == GenMode::Pulsed {
            o.add("per_pulse", "true");
        }
        o
    }

    fn item_json(&self, c: &ChainItem) -> BString {
        let mut o = Obj::default();
        o.add("source_file", json::quote(&c.path));
        o.text("source_datatype", &datatype(&c.fp));
        o.num("source_rate_hz", if c.file_rate > 0.0 { c.file_rate } else { self.rate });
        o.num("segment_start_s", c.start);
        o.num("segment_length_s", c.len);
        o.num("offset_hz", c.offset);
        o.add("level_dbfs", if c.keep_level { "\"as recorded\"".into() } else { json::number(c.amp_db) });
        o.add("repeats", c.repeats.to_string());
        o.num("gap_after_s", c.gap_after);
        o.close().into()
    }

    fn pulse_json(&self, o: &mut Obj) {
        let p = self;
        o.num("pri_s", p.pri);
        o.num("pulse_width_s", p.pw);
        o.text("edge", p.edge.name());
        if p.edge != EdgeShape::Rect {
            o.num("rise_s", p.rise);
            o.num("fall_s", p.fall);
        }
        o.text("pri_pattern", p.pri_pattern.name());
        match p.pri_pattern {
            PriPattern::Fixed => {}
            PriPattern::Stagger => {
                let all: Vec<String> = p.stagger.iter().map(|&v| json::number(v)).collect();
                o.add("stagger_s", format!("[{}]", all.join(", ")));
            }
            PriPattern::Jitter => {
                o.num("jitter_pct", p.jitter_pct);
                o.add("seed", p.seed.to_string());
            }
        }
        o.add("burst_pulses", p.burst_pulses.to_string());
        o.num("burst_gap_s", p.burst_gap);
        o.num("start_delay_s", p.start_delay);
        o.text("intrapulse", p.intra.name());
        match p.intra {
            IntraMod::None => {}
            IntraMod::Barker => o.add("barker_length", p.barker_len.to_string()),
            _ => o.num("chirp_bw_hz", p.chirp_bw),
        }
    }
}

/// "ci16", or "ci16_be".
fn datatype(fp: &FormatParams) -> String {
    format!("{}{}", fp.fmt.short(), if fp.big_endian { "_be" } else { "" })
}

/// A JSON object on one line.
#[derive(Default)]
struct Obj(Vec<u8>);
impl Obj {
    fn add(&mut self, key: &str, value: impl AsRef<[u8]>) {
        self.0.extend_from_slice(if self.0.is_empty() { b"{" } else { b", " });
        self.0.extend_from_slice(format!("\"{key}\": ").as_bytes());
        self.0.extend_from_slice(value.as_ref());
    }
    fn num(&mut self, key: &str, v: f64) {
        self.add(key, json::number(v));
    }
    fn text(&mut self, key: &str, v: &str) {
        self.add(key, format!("\"{v}\""));
    }
    fn close(mut self) -> Vec<u8> {
        self.0.push(b'}');
        self.0
    }
}
