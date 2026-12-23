//! The options: one table for parsing and for --help. It has all the options of wvt, so
//! that a command line means the same in both programs; `main` says which functions are
//! not in wvt-rs.
use bstr::{BStr, BString, ByteSlice};
use wvt_audio::demod::{AudioMode, AudioParams};
use wvt_common::num::parse_si;
use wvt_dsp::analysis::{AnaKind, OPTION_HELP};
use wvt_dsp::live_detect::SignalOptions;
use wvt_io::container::{BlueLayout, FileContainer};
use wvt_io::format::{parse_format_name, SampleFormat};
use wvt_live::device::StreamConfig;
use wvt_siggen::params::{EdgeShape, GenMode, IntraMod, PriPattern, SweepShape, WaveformParams};
use wvt_siggen::tx_limits::{parse_bands, TxLimits};

use crate::cli::Cli;
use crate::config::{parse_whole, Blue, Config, GpuMode};

/// What the options say about the format of a file.
#[derive(Debug, Clone, Copy, Default)]
pub struct Overrides {
    /// The format and whether it is big-endian.
    pub fmt: Option<(SampleFormat, bool)>,
    pub rate: Option<f64>,
    pub fc: Option<f64>,
    pub header: Option<i64>,
    pub swap_iq: bool,
}

/// An option that prints something and ends the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Help,
    ListZmqFormats,
    ListDevices,
    ListAudioDevices,
}

/// Where --write-config writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteTo {
    /// wvt.conf in the config folder
    Default,
    Terminal,
    File(BString),
}

/// The transmitter of --tx.
#[derive(Debug, Clone, Default)]
pub struct Tx {
    pub driver: BString,
    pub args: BString,
    pub antenna: BString,
    pub gain: f64,
    pub channel: i64,
}

type Pair = (f64, f64);

pub struct Options {
    pub action: Option<Action>,
    pub file: Overrides,
    pub chan: Option<Pair>,
    /// Seconds; -1 = the start or the end of the file.
    pub segment: Pair,
    pub view: Option<Pair>,
    pub scale: f32,
    pub size: (i64, i64),
    pub gpu: GpuMode,
    pub gpu_device: Option<i64>,
    pub write_config: Option<WriteTo>,
    pub force: bool,
    pub show_config: bool,

    pub headless: bool,
    pub screenshot: BString,
    pub session_out: BString,

    pub analyze: Option<AnaKind>,
    pub analyze_out: BString,
    pub analyze_opts: BString,
    pub analyze_json: Option<bool>,
    pub analyze_annotate: bool,

    /// --device was given.
    pub have_device: bool,
    pub dev: StreamConfig,
    pub zmq_format: Option<String>,
    /// The device fields that options set; an SDR profile leaves them.
    pub given: Vec<&'static str>,
    pub no_gui: bool,

    pub record: Option<BString>,
    /// The container of a recording, an export and (when given) a generated file.
    pub container: FileContainer,
    pub container_given: bool,
    pub blue: Blue,
    pub cf32: bool,
    pub max_seconds: Option<f64>,
    pub record_on_signal: bool,
    pub live_detect: bool,
    pub signal_opt_given: bool,
    pub signal: SignalOptions,

    pub publish: Option<String>,
    pub publish_format: Option<String>,
    pub publish_ttl: u8,

    /// An option set a value of the generator.
    pub have_gen: bool,
    /// --siggen
    pub open_gen: bool,
    pub gen: WaveformParams,
    pub have_offset: bool,
    pub have_sweep: bool,
    pub play_file: BString,
    pub play_rate: f64,
    pub chain_file: BString,
    pub chain_adds: Vec<BString>,
    pub chain_loops: Option<i32>,
    pub gen_out: Option<BString>,
    pub gen_sample: SampleFormat,
    pub gen_seconds: f64,
    pub gen_events: i64,
    pub gen_annotate: bool,
    pub have_tx: bool,
    pub tx: Tx,
    pub tx_dry_run: bool,
    pub tx_confirmed: bool,
    pub tx_limits: TxLimits,

    pub extract_out: BString,
    pub extract: Option<Pair>,
    pub extract_band: Option<Pair>,
    pub extract_ci16: bool,
    pub extract_overwrite: bool,
    pub suppress: BString,

    pub audio: AudioParams,
    pub export_window: bool,
    /// --audio was given.
    pub have_audio: bool,
    pub audio_device: BString,
    pub volume_db: f64,
    pub audio_out: BString,
}

impl Options {
    /// The values before the options: those of the configuration file.
    pub fn new(cfg: &Config) -> Options {
        Options {
            action: None,
            file: Overrides::default(),
            chan: None,
            segment: (-1.0, -1.0),
            view: None,
            scale: cfg.ui_scale as f32,
            size: cfg.ui_size,
            gpu: cfg.gpu,
            gpu_device: cfg.gpu_device,
            write_config: None,
            force: false,
            show_config: false,
            headless: false,
            screenshot: BString::default(),
            session_out: BString::default(),
            analyze: None,
            analyze_out: BString::default(),
            analyze_opts: BString::default(),
            analyze_json: None,
            analyze_annotate: false,
            have_device: false,
            dev: StreamConfig::default(),
            zmq_format: None,
            given: Vec::new(),
            no_gui: false,
            record: None,
            container: cfg.recording_container,
            container_given: false,
            blue: cfg.blue,
            cf32: cfg.recording_cf32,
            max_seconds: cfg.recording_max_seconds,
            record_on_signal: false,
            live_detect: false,
            signal_opt_given: false,
            signal: SignalOptions::default(),
            publish: None,
            publish_format: None,
            publish_ttl: cfg.zmq_ttl,
            have_gen: false,
            open_gen: false,
            gen: WaveformParams::default(),
            have_offset: false,
            have_sweep: false,
            play_file: BString::default(),
            play_rate: 0.0,
            chain_file: BString::default(),
            chain_adds: Vec::new(),
            chain_loops: None,
            gen_out: None,
            gen_sample: cfg.siggen_sample,
            gen_seconds: 0.0,
            gen_events: 0,
            gen_annotate: false,
            have_tx: false,
            tx: Tx { driver: "uhd".into(), ..Default::default() },
            tx_dry_run: false,
            tx_confirmed: false,
            tx_limits: TxLimits::default(),
            extract_out: BString::default(),
            extract: None,
            extract_band: None,
            extract_ci16: cfg.export_band_ci16,
            extract_overwrite: false,
            suppress: BString::default(),
            audio: AudioParams::default(),
            export_window: false,
            have_audio: false,
            audio_device: BString::default(),
            volume_db: -6.0,
            audio_out: BString::default(),
        }
    }
}

type Done = Result<(), String>;

/// "A:B" with SI suffixes.
fn pair(v: &[u8]) -> Option<Pair> {
    let (a, b) = v.split_once_str(":")?;
    Some((parse_si(a)?, parse_si(b)?))
}
/// A whole number in the range; "abc" is an error, not 0.
fn whole(name: &str, v: &BStr, lo: i64, hi: i64) -> Result<i64, String> {
    let n = parse_whole(v).filter(|n| (lo..=hi).contains(n));
    n.ok_or_else(|| format!("{name} wants a whole number from {lo} to {hi} (got '{v}')"))
}
/// The value for one of the words.
fn word<T: Copy>(v: &BStr, all: &[(&str, T)], error: &str) -> Result<T, String> {
    all.iter().find(|w| *v == w.0).map(|w| w.1).ok_or_else(|| error.into())
}
/// "name[:args]"
fn device(v: &BStr) -> (&BStr, &BStr) {
    let (driver, args) = v.split_once_str(":").unwrap_or((v, b""));
    (driver.as_bstr(), args.as_bstr())
}

fn flag(set: fn(&mut Options)) -> impl Fn(&mut Options, &BStr) -> Done {
    move |o, _| {
        set(o);
        Ok(())
    }
}
fn text(to: fn(&mut Options) -> &mut BString) -> impl Fn(&mut Options, &BStr) -> Done {
    move |o, v| {
        *to(o) = v.into();
        Ok(())
    }
}
/// A number of the generator: the option also opens the generator.
fn gen(name: &'static str, set: fn(&mut Options, f64)) -> impl Fn(&mut Options, &BStr) -> Done {
    move |o, v| {
        set(o, parse_si(v).ok_or_else(|| format!("bad value for {name}"))?);
        o.have_gen = true;
        Ok(())
    }
}
fn pairs(error: &'static str, set: fn(&mut Options, Pair)) -> impl Fn(&mut Options, &BStr) -> Done {
    move |o, v| {
        set(o, pair(v).ok_or(error)?);
        Ok(())
    }
}
fn shape(name: &'static str, to: fn(&mut Options) -> &mut SweepShape) -> impl Fn(&mut Options, &BStr) -> Done {
    const SHAPES: [(&str, SweepShape); 3] =
        [("up", SweepShape::RampUp), ("down", SweepShape::RampDown), ("tri", SweepShape::Triangle)];
    move |o, v| {
        *to(o) = word(v, &SHAPES, &format!("{name} wants up, down or tri"))?;
        sweep(o);
        Ok(())
    }
}
fn sweep(o: &mut Options) {
    (o.have_gen, o.have_sweep) = (true, true);
}
/// An option of a radio: a device field that an SDR profile leaves then.
fn radio(
    field: &'static str,
    set: impl Fn(&mut StreamConfig, &BStr) -> Done + 'static,
) -> impl Fn(&mut Options, &BStr) -> Done {
    move |o, v| {
        set(&mut o.dev, v)?;
        o.given.push(field);
        Ok(())
    }
}

const USER_CONFIG: &str = if cfg!(windows) { r"%APPDATA%\wvt" } else { "~/.config/wvt" };

pub fn table() -> Cli<Options> {
    let mut c = Cli::new();
    c.section("options:");
    c.add(
        "-f, --format",
        "FMT",
        "cf32 | cf64 | ci16 | ci32 | ci8 | cu8  (suffix _be for big-endian)",
        |o: &mut Options, v| {
            o.file.fmt = Some(parse_format_name(v).ok_or_else(|| format!("unknown format '{v}'"))?);
            Ok(())
        },
    );
    c.add("-r, --rate", "HZ", "sample rate, SI suffixes allowed (e.g. 2.4M)", |o, v| {
        o.file.rate = Some(parse_si(v).filter(|r| *r > 0.0).ok_or("bad rate")?);
        Ok(())
    });
    c.add("-c, --fc", "HZ", "center frequency (e.g. 915M)", |o, v| {
        o.file.fc = Some(parse_si(v).ok_or("bad center frequency")?);
        Ok(())
    });
    c.add("-H, --header", "BYTES", "bytes to skip at the start of the file", |o, v| {
        o.file.header = Some(whole("--header", v, 0, i64::MAX)?);
        Ok(())
    });
    c.add("--swap-iq", "", "swap I and Q", flag(|o| o.file.swap_iq = true));
    c.add(
        "--chan",
        "OFF:BW",
        "enable the channel filter, e.g. --chan 300k:150k",
        pairs("--chan wants OFFSET:BW", |o, p| o.chan = Some(p)),
    );
    c.add(
        "--segment",
        "T0:T1",
        "load only this part of the file, in seconds; -1 = file\nstart / end, e.g. --segment 40:50 or --segment 40:-1",
        |o, v| {
            let (a, b) = pair(v).ok_or("--segment wants T0:T1 (-1 = file start / end)")?;
            if a >= 0.0 && b >= 0.0 && b <= a {
                return Err("--segment end must be after its start".into());
            }
            o.segment = (a, b);
            Ok(())
        },
    );
    c.add(
        "--view",
        "T0:T1",
        "initial time range in seconds, e.g. --view 0.5:0.52",
        pairs("--view wants T0:T1", |o, p| o.view = Some(p)),
    );
    c.add("--software", "", "force the software renderer (no OpenGL)", flag(|_| ()));
    c.add(
        "--headless",
        "",
        "draw the window in memory, with no display or X server\n(with --screenshot or --session-out)",
        flag(|o| o.headless = true),
    );
    c.add("--scale", "S", "UI scale factor (default 1, or $WVT_SCALE)", |o, v| {
        let s = parse_si(v).filter(|s| (0.5..=4.0).contains(s));
        o.scale = s.ok_or("--scale wants a number from 0.5 to 4")? as f32;
        Ok(())
    });
    c.add("--geometry", "WxH", "initial window size (default 1600x950)", |o, v| {
        let (w, h) = v.split_once_str("x").ok_or("--geometry wants WxH, e.g. 1600x950")?;
        let side = |name, s: &[u8]| whole(name, s.as_bstr(), 100, 16384);
        o.size = (side("--geometry width", w)?, side("--geometry height", h)?);
        Ok(())
    });
    c.add("--screenshot", "F", "render, write a PPM screenshot to F and exit", text(|o| &mut o.screenshot));
    c.add(
        "--session-out",
        "F",
        "open the file and options, write a file session to F and exit",
        text(|o| &mut o.session_out),
    );
    c.add(
        "--analyze",
        "KIND",
        "open the Analysis window on this tab: measure | spectrum | histogram |\n\
         constellation | pulses | correlation | symbols | cyclo | demod | detect | phasenoise | rangedoppler\n\
         (with --analyze-out: no window; the region is --view, else the segment)",
        |o, v| {
            let kind = v.to_str().ok().and_then(AnaKind::from_name);
            o.analyze = Some(kind.ok_or_else(|| format!("--analyze: unknown kind '{v}'"))?);
            Ok(())
        },
    );
    c.add(
        "--analyze-out",
        "F",
        "write the --analyze result to F as text and CSV (- = the terminal) and exit",
        text(|o| &mut o.analyze_out),
    );
    c.add(
        "--analyze-format",
        "text|json",
        "the format of --analyze-out (default: json when F ends in .json, else text)",
        |o, v| {
            o.analyze_json = Some(word(v, &[("text", false), ("json", true)], "--analyze-format wants text or json")?);
            Ok(())
        },
    );
    c.add(
        "--analyze-annotate",
        "",
        "with --analyze detect: also write the signals into the recording's\n\
         .sigmf-meta as annotations (replaces the ones wvt wrote before)",
        flag(|o| o.analyze_annotate = true),
    );
    c.add(
        "--analyze-opt",
        "K=V,...",
        format!("settings of the analysis, e.g. nfft=65536,band=10k:20k:\n{OPTION_HELP}"),
        text(|o| &mut o.analyze_opts),
    );
    c.add(
        "--gpu",
        "auto|on|off",
        "GPU processing, CUDA or Metal (default auto, or $WVT_GPU);\non = stop if no GPU can be used",
        |o, v| {
            o.gpu = GpuMode::parse(v).ok_or("--gpu wants auto, on or off")?;
            Ok(())
        },
    );
    c.add("--gpu-device", "N", "use GPU N (see --list-devices)", |o, v| {
        o.gpu_device = Some(whole("--gpu-device", v, 0, 63)?);
        Ok(())
    });
    c.note(
        "-v, --verbose",
        "[LEVEL]",
        "print log messages to the console: debug | info | warn | error\n\
         (default info; without -v only warnings and errors print)",
    );
    c.note(
        "--log-dir",
        "DIR",
        if cfg!(windows) {
            "log file folder (default $WVT_LOG_DIR, then %TEMP%)"
        } else {
            "log file folder (default $WVT_LOG_DIR, then $TMPDIR, then /tmp)"
        },
    );
    c.note("--no-log-file", "", "don't write wvt_log_<date>_<time>.log");
    c.note("--config", "FILE", "configuration file (default $WVT_CONFIG, then wvt.conf in the config folder)");
    c.note(
        "--config-dir",
        "DIR",
        if cfg!(windows) {
            "config folder (default: the first that exists of config/ next to the program,\n\
         config/ in the folder above it, %APPDATA%\\wvt)"
        } else {
            "config folder (default: the first that exists of config/ next to the program,\n\
         config/ in the folder above it, ~/.config/wvt)"
        },
    );
    c.note("--no-config", "", "read no configuration file: the built-in defaults");
    c.add(
        "--write-config",
        "[FILE]",
        format!(
            "write a configuration file with every key and exit\n\
             (- = the terminal; no FILE = wvt.conf in the config folder, else {USER_CONFIG}/wvt.conf)"
        ),
        |o, v| {
            // An empty name is no --write-config, as in C++.
            o.write_config = match v.as_bytes() {
                b"" => None,
                b"-" => Some(WriteTo::Terminal),
                f if f == BARE_WRITE_CONFIG.as_bytes() => Some(WriteTo::Default),
                f => Some(WriteTo::File(f.into())),
            };
            Ok(())
        },
    );
    c.add("--force", "", "with --write-config: replace an existing file", flag(|o| o.force = true));
    c.add(
        "--show-config",
        "",
        "print each setting, its value and where it came from, and exit",
        flag(|o| o.show_config = true),
    );
    c.action("-h, --help", "show this help", |o| o.action = Some(Action::Help));

    c.section("live devices (-c and -r set the tuning):");
    c.add(
        "--device",
        "DEV",
        "rtlsdr[:INDEX|SERIAL] | uhd[:ARGS] | bb[:SERIAL] | skiq[:SERIAL|#N] | zmq[:ADDR] | sim\n\
         e.g. --device uhd  --device uhd:addr=192.168.10.2  --device rtlsdr:0  --device bb  --device skiq:#0\n\
         zmq receives the stream of another wvt (--publish): ADDR is HOST[:PORT] of the publisher (TCP),\n\
         or udp:// and an address of this computer, or a multicast group (UDP)\n\
         (default: zmq.address, else this computer's address, port 5600);\n\
         with --zmq-format, ADDR is where the format receives (default: the format file's address)",
        |o, v| {
            let (driver, args) = device(v);
            (o.dev.driver, o.dev.args) = (driver.to_string(), args.to_string());
            o.have_device = true;
            Ok(())
        },
    );
    c.add(
        "--zmq-format",
        "NAME",
        "the message format of --device zmq: wvt (the built-in format) or the NAME of\n\
         <config folder>/zmq_NAME.ini (default: zmq.format, else wvt); see --list-zmq-formats",
        |o, v| {
            o.zmq_format = Some(v.to_string());
            Ok(())
        },
    );
    c.action(
        "--list-zmq-formats",
        "print the ZMQ message formats of the config folder, with their errors, and exit",
        |o| o.action = Some(Action::ListZmqFormats),
    );
    c.add("--gain", "DB|auto", "receiver gain (default 30 dB)", |o, v| {
        if *v == "auto" {
            o.dev.agc = true;
        } else {
            o.dev.gain = parse_si(v).ok_or("bad gain")?;
        }
        o.given.extend(["gain", "agc"]);
        Ok(())
    });
    c.add("--ref-level", "DBM", "BB60: strongest expected input (default -20 dBm)", |o, v| {
        o.dev.gain = parse_si(v).ok_or("bad reference level")?;
        o.given.push("gain");
        Ok(())
    });
    c.add(
        "--atten",
        "auto|0|10|20|30",
        "BB60 attenuator (default auto)",
        radio("atten", |d, v| {
            let all = [("auto", -1), ("0", 0), ("10", 1), ("20", 2), ("30", 3)];
            d.bb_atten = word(v, &all, "--atten wants auto, 0, 10, 20 or 30")?;
            Ok(())
        }),
    );
    c.add(
        "--bb-amp",
        "auto|0-3",
        "BB60 amplifier setting (default auto)",
        radio("amp", |d, v| {
            let all = [("auto", -1), ("0", 0), ("1", 1), ("2", 2), ("3", 3)];
            d.bb_amp = word(v, &all, "--bb-amp wants auto or 0-3")?;
            Ok(())
        }),
    );
    c.add(
        "--ext-ref",
        "",
        "BB60: lock to a 10 MHz reference on port 1; Sidekiq: use the external reference clock",
        radio("ext_ref", |d, _| {
            d.ext_ref = true;
            Ok(())
        }),
    );
    c.add(
        "--antenna",
        "NAME",
        "USRP receive antenna (e.g. RX2, TX/RX) or Sidekiq RF port (e.g. \"J3 (RX A2)\" or J1; default: the device's)",
        radio("port", |d, v| {
            d.antenna = v.into();
            Ok(())
        }),
    );
    c.add(
        "--usrp-channel",
        "N",
        "USRP receive / transmit channel (X310, N310, X410 have several; default 0)",
        |o, v| {
            o.tx.channel = whole("--usrp-channel", v, 0, 63)?;
            o.dev.channel = o.tx.channel as i32;
            o.given.push("channel");
            Ok(())
        },
    );
    c.add(
        "--ref",
        "SRC",
        "USRP clock and time reference: internal | external | gpsdo",
        radio("ref", |d, v| {
            d.reference = v.into();
            Ok(())
        }),
    );
    c.add(
        "--bandwidth",
        "HZ",
        "USRP analog / BB60 I/Q / Sidekiq RF bandwidth (default: automatic)",
        radio("bandwidth", |d, v| {
            d.bandwidth = parse_si(v).ok_or("bad bandwidth")?;
            Ok(())
        }),
    );
    c.add(
        "--bias-tee",
        "",
        "RTL-SDR: power an LNA / active antenna over the coax",
        radio("bias_tee", |d, _| {
            d.bias_tee = true;
            Ok(())
        }),
    );
    c.add(
        "--direct-sampling",
        "I|Q",
        "RTL-SDR: HF direct sampling (v3: Q)",
        radio("direct_sampling", |d, v| {
            d.direct_sampling = match v.as_bytes() {
                b"I" | b"i" | b"1" => 1,
                b"Q" | b"q" | b"2" => 2,
                _ => 0,
            };
            Ok(())
        }),
    );
    c.add(
        "--ppm",
        "N",
        "RTL-SDR frequency correction",
        radio("ppm", |d, v| {
            d.ppm = whole("--ppm", v, -1000, 1000)? as i32;
            Ok(())
        }),
    );
    c.action("--list-devices", "print attached devices and GPUs, and exit", |o| {
        o.action = Some(Action::ListDevices);
    });

    c.section("recording (needs --device):");
    c.add("--record", "PREFIX", "record to PREFIX_<date>_<time>_<fc>_<rate>.<ext>", |o, v| {
        o.record = Some(v.into());
        Ok(())
    });
    c.add("--record-format", "sigmf|raw|blue", "(default sigmf; blue = a BLUE .tmp file)", |o, v| {
        let c = v.to_str().ok().and_then(FileContainer::parse);
        o.container = c.ok_or("--record-format wants sigmf, raw or blue")?;
        o.container_given = true;
        Ok(())
    });
    c.add("--blue-type", "1000|2000", "BLUE files: one stream, or frames of --blue-frame (default 1000)", |o, v| {
        o.blue.framed = word(v, &[("1000", false), ("2000", true)], "--blue-type wants 1000 or 2000")?;
        Ok(())
    });
    c.add("--blue-frame", "N", "samples per frame of a type 2000 BLUE file (default 1024)", |o, v| {
        let max = BlueLayout::MAX_FRAME;
        let n = parse_whole(v).filter(|n| (1..=i64::from(max)).contains(n));
        o.blue.frame = n.ok_or_else(|| format!("--blue-frame wants 1 to {max} samples"))? as i32;
        Ok(())
    });
    c.add("--record-sample", "native|cf32", "(default native: cu8 for RTL-SDR, ci16 for USRP and BB60)", |o, v| {
        o.cf32 = word(v, &[("native", false), ("cf32", true)], "--record-sample wants native or cf32")?;
        Ok(())
    });
    c.add("--record-duration", "T", "stop after T seconds, e.g. 30", |o, v| {
        o.max_seconds = Some(parse_si(v).filter(|t| *t > 0.0).ok_or("bad --record-duration")?);
        Ok(())
    });
    c.add(
        "--record-on-signal",
        "",
        "with --record: wait for a signal, record it, and wait for the next one.\n\
         Signals that are on at the start do not count. --chan limits the band",
        flag(|o| o.record_on_signal = true),
    );
    c.add("--live-detect", "", "mark the signals on the live waterfall", flag(|o| o.live_detect = true));
    c.add(
        "--signal-opt",
        "K=V,...",
        "settings of --live-detect and --record-on-signal: threshold (dB over the\n\
         noise, default 10), min-bw, min-duration, gap, before (s to record before\n\
         the signal, default 0.25), after (s after it, default 1), count (stop after\n\
         this many recordings), e.g. threshold=15,min-duration=50m,count=10",
        |o, v| {
            o.signal_opt_given = true;
            o.signal.set(v).map_err(|e| format!("--signal-opt: {e}"))
        },
    );
    c.add("--no-gui", "", "record or publish without opening a window (Ctrl+C stops)", flag(|o| o.no_gui = true));

    c.section("network stream (needs --device):");
    c.add(
        "--publish",
        "ADDR",
        "publish the live stream: listen on ADDR, [HOST|*]:PORT (\"\" = *:5600), for any number of\n\
         subscribers over TCP (--device zmq:THIS_HOST:PORT); or udp://a.b.c.d[:PORT] (the subscriber)\n\
         or a multicast group [IFACE;]GROUP[:PORT] to send on UDP (default port 5600).\n\
         With a tcp --publish-format: HOST:PORT (*:PORT listens on all interfaces), or \"\" for the file's address",
        |o, v| {
            o.publish = Some(v.to_string());
            Ok(())
        },
    );
    c.add(
        "--publish-format",
        "NAME",
        "the message format of --publish: wvt (the built-in format) or the NAME of\n\
         <config folder>/zmq_NAME.ini (default: publish.format, else wvt); see --list-zmq-formats",
        |o, v| {
            o.publish_format = Some(v.to_string());
            Ok(())
        },
    );
    c.add("--publish-ttl", "N", "multicast hops (default zmq.ttl, 1: the local network only)", |o, v| {
        o.publish_ttl = whole("--publish-ttl", v, 1, 255)? as u8;
        Ok(())
    });

    generator(&mut c);

    c.section("export part of a file (the --segment limits it; --record-format sigmf|raw|blue):");
    c.add(
        "--extract-out",
        "PATH",
        "write it to PATH (.sigmf-data / .sigmf-meta, .tmp, or raw) and exit",
        text(|o| &mut o.extract_out),
    );
    c.add(
        "--extract",
        "T0:T1",
        "time range in seconds (default: the whole segment)",
        pairs("--extract wants T0:T1", |o, p| o.extract = Some(p)),
    );
    c.add(
        "--extract-band",
        "LO:HI",
        "only this band (absolute Hz), mixed to 0 Hz, filtered and\n\
         decimated; without it the samples are copied unchanged",
        pairs("--extract-band wants LO:HI", |o, p| o.extract_band = Some(p)),
    );
    c.add("--extract-format", "cf32|ci16", "band output format (default cf32)", |o, v| {
        o.extract_ci16 = word(v, &[("cf32", false), ("ci16", true)], "--extract-format wants cf32 or ci16")?;
        Ok(())
    });
    c.add("--extract-overwrite", "", "replace existing output files", flag(|o| o.extract_overwrite = true));
    c.add(
        "--suppress",
        "FILE.json",
        "suppress the signals that the rules in FILE.json match (issue #161):\n\
         with --extract-out, in the exported copy (full band); else\n\
         open the Suppression window (Ctrl+U) with these settings",
        text(|o| &mut o.suppress),
    );
    c.add(
        "--export-window",
        "",
        "open the export window (Ctrl+E): the --chan band, or the view",
        flag(|o| o.export_window = true),
    );

    c.section("audio (the channel comes from --chan OFFSET:BW; without it: 0 Hz, the mode's width):");
    c.add("--audio", "am|nfm|wfm|usb|lsb|cw", "open the audio window and play", |o, v| {
        let mode = AudioMode::ALL.into_iter().find(|m| v.eq_ignore_ascii_case(m.name().as_bytes()));
        o.audio.mode = mode.ok_or("--audio wants am, nfm, wfm, usb, lsb or cw")?;
        o.have_audio = true;
        Ok(())
    });
    c.add(
        "--audio-out",
        "FILE.wav",
        "demodulate to WAV and exit: the file (or --view range),\n\
         or with --device the live stream until Ctrl+C / --record-duration",
        text(|o| &mut o.audio_out),
    );
    c.add("--audio-device", "NAME", "sound output (default: system default)", text(|o| &mut o.audio_device));
    c.action("--list-audio-devices", "print sound output devices and exit", |o| {
        o.action = Some(Action::ListAudioDevices);
    });
    c.add("--volume", "DB", "playback volume (default -6)", |o, v| {
        o.volume_db = parse_si(v).ok_or("bad --volume")?;
        Ok(())
    });
    c.add("--squelch", "DBFS", "mute while the channel power is below this", |o, v| {
        o.audio.squelch_db = parse_si(v).ok_or("bad --squelch")?;
        o.audio.squelch = true;
        Ok(())
    });
    c.epilogue(
        "Format, rate and center frequency are auto-detected from SigMF metadata,\n\
         gqrx file names and extensions (.cu8 .cs8 .cs16 .cf32 ...) when possible.\n",
    );
    c
}

/// What `main` puts after a --write-config without a FILE: no name on a command line is it.
pub const BARE_WRITE_CONFIG: &str = "\u{1}config-folder";

fn generator(c: &mut Cli<Options>) {
    c.section("signal generator (-c sets the center frequency, -r the sample rate):");
    c.add("--siggen", "", "open the signal generator window", flag(|o| o.open_gen = true));
    c.add("--gen", "cw|pulsed|playback", "waveform mode (also opens the window)", |o, v| {
        const MODES: [(&str, GenMode); 3] =
            [("cw", GenMode::Cw), ("pulsed", GenMode::Pulsed), ("playback", GenMode::Playback)];
        o.gen.mode = word(v, &MODES, "--gen wants cw, pulsed or playback")?;
        o.have_gen = true;
        Ok(())
    });
    c.add(
        "--offset",
        "HZ",
        "carrier offset from the center (default 100k)",
        gen("--offset", |o, v| (o.gen.offset, o.have_offset) = (v, true)),
    );
    c.add("--amp", "DBFS", "peak amplitude (default -6)", gen("--amp", |o, v| o.gen.amp_db = v));
    c.add("--drift", "HZ", "CW frequency drift per second", gen("--drift", |o, v| o.gen.drift_hz_per_sec = v));
    c.add(
        "--sweep",
        "FROM:TO",
        "frequency sweep, offsets from the center (e.g. -400k:400k); CW or,\nwith --gen pulsed, pulse to pulse",
        pairs("--sweep wants A:B", |o, (from, to)| {
            (o.gen.f_from, o.gen.f_to) = (from, to);
            if o.gen.f_sweep == SweepShape::Off {
                o.gen.f_sweep = SweepShape::RampUp;
            }
            sweep(o);
        }),
    );
    c.add("--sweep-shape", "up|down|tri", "frequency sweep shape", shape("--sweep-shape", |o| &mut o.gen.f_sweep));
    c.add(
        "--sweep-step",
        "HZ:DWELL",
        "stepped frequency sweep",
        pairs("--sweep-step wants A:B", |o, (step, dwell)| {
            (o.gen.f_step, o.gen.f_dwell) = (step, dwell);
            o.gen.f_sweep = SweepShape::Stepped;
            sweep(o);
        }),
    );
    c.add("--sweep-time", "S", "sweep period", |o, v| {
        o.gen.sweep_period = parse_si(v).ok_or("bad --sweep-time")?;
        sweep(o);
        Ok(())
    });
    c.add(
        "--level-sweep",
        "FROM:TO",
        "level sweep in dBFS over the same period (CW or pulsed)",
        pairs("--level-sweep wants A:B", |o, (from, to)| {
            (o.gen.a_from, o.gen.a_to) = (from, to);
            if o.gen.a_sweep == SweepShape::Off {
                o.gen.a_sweep = SweepShape::RampUp;
            }
            sweep(o);
        }),
    );
    c.add(
        "--level-shape",
        "up|down|tri",
        "level sweep shape (sweeps repeat until stopped)",
        shape("--level-shape", |o| &mut o.gen.a_sweep),
    );
    c.add("--pri", "S", "pulse repetition interval", gen("--pri", |o, v| o.gen.pri = v));
    c.add(
        "--prf",
        "HZ",
        "pulse repetition frequency (sets --pri to 1/HZ)",
        gen("--prf", |o, f| o.gen.pri = if f > 0.0 { 1.0 / f } else { 0.0 }),
    );
    c.add("--pw", "S", "pulse width, edges included", gen("--pw", |o, v| o.gen.pw = v));
    c.add("--edge", "rect|linear|cos|gauss", "pulse edge shape", |o, v| {
        const EDGES: [(&str, EdgeShape); 4] = [
            ("rect", EdgeShape::Rect),
            ("linear", EdgeShape::Linear),
            ("cos", EdgeShape::RaisedCos),
            ("gauss", EdgeShape::Gaussian),
        ];
        o.gen.edge = word(v, &EDGES, "--edge wants rect, linear, cos or gauss")?;
        o.have_gen = true;
        Ok(())
    });
    c.add("--rise", "S", "rise time of the pulse edge", gen("--rise", |o, v| o.gen.rise = v));
    c.add("--fall", "S", "fall time of the pulse edge", gen("--fall", |o, v| o.gen.fall = v));
    c.add("--stagger", "S,S,..", "PRIs used in turn", |o, v| {
        let all: Option<Vec<f64>> = v.split_str(",").map(parse_si).collect();
        o.gen.stagger = all.ok_or("bad --stagger list")?;
        o.gen.pri_pattern = PriPattern::Stagger;
        o.have_gen = true;
        Ok(())
    });
    c.add(
        "--jitter",
        "PCT",
        "random PRI jitter in percent",
        gen("--jitter", |o, v| (o.gen.jitter_pct, o.gen.pri_pattern) = (v, PriPattern::Jitter)),
    );
    c.add("--seed", "N", "random seed for the jitter and the noise", |o, v| {
        o.gen.seed = whole("--seed", v, 0, u32::MAX.into())? as u32;
        Ok(())
    });
    c.add("--burst", "N[:GAP]", "N pulses per burst, GAP seconds of extra silence after each", |o, v| {
        let (n, gap) = v.split_once_str(":").map_or((v.as_bytes(), None), |(n, g)| (n, Some(g)));
        o.gen.burst_pulses = whole("--burst", n.as_bstr(), 0, i32::MAX.into())? as i32;
        if let Some(g) = gap {
            o.gen.burst_gap = parse_si(g).ok_or("--burst wants N or N:GAP")?;
        }
        o.have_gen = true;
        Ok(())
    });
    c.add("--delay", "S", "silence before the first pulse", gen("--delay", |o, v| o.gen.start_delay = v));
    c.add("--lfm", "up|down|tri:BW", "chirp each pulse, e.g. --lfm up:2M", |o, v| {
        const DIRS: [(&str, IntraMod); 3] =
            [("up", IntraMod::LfmUp), ("down", IntraMod::LfmDown), ("tri", IntraMod::LfmTriangle)];
        const WANT: &str = "--lfm wants up|down|tri:BW, e.g. up:2M";
        let (dir, bw) = v.split_once_str(":").ok_or(WANT)?;
        o.gen.intra = word(dir.as_bstr(), &DIRS, WANT)?;
        o.gen.chirp_bw = parse_si(bw).ok_or(WANT)?;
        o.have_gen = true;
        Ok(())
    });
    c.add("--barker", "N", "Barker phase code (2 3 4 5 7 11 13)", |o, v| {
        o.gen.barker_len = whole("--barker", v, 0, i32::MAX.into())? as i32;
        o.gen.intra = IntraMod::Barker;
        o.have_gen = true;
        Ok(())
    });
    c.add(
        "--play",
        "FILE",
        "play back a SigMF or raw IQ recording (-f overrides its format;\n\
         its rate and frequency become -r and -c unless given)",
        |o, v| {
            o.play_file = v.into();
            o.gen.mode = GenMode::Playback;
            o.have_gen = true;
            Ok(())
        },
    );
    c.add(
        "--play-rate",
        "HZ",
        "the recording's sample rate (resampled to -r if different)",
        gen("--play-rate", |o, v| o.play_rate = v),
    );
    c.add(
        "--play-segment",
        "START:LEN",
        "play part of it (LEN 0 = to the end)",
        pairs("--play-segment wants START:LEN, e.g. 0.5:0.1", |o, p| (o.gen.play_start, o.gen.play_len) = p),
    );
    c.add("--play-gap", "S", "silence between repeats", gen("--play-gap", |o, v| o.gen.play_gap = v));
    c.add("--play-once", "", "don't repeat", flag(|o| o.gen.play_loop = false));
    c.add("--chain", "FILE", "play a chain saved from the window (.wvtchain.json)", |o, v| {
        o.chain_file = v.into();
        o.have_gen = true;
        Ok(())
    });
    c.add(
        "--chain-add",
        "PATH[@OFFSET][:N]",
        "add a recording to the chain (repeatable), played N times,\n\
         e.g. b13.sigmf-meta@250k:3; the first sets -r and -c unless given",
        |o, v| {
            o.chain_adds.push(v.into());
            o.have_gen = true;
            Ok(())
        },
    );
    c.add("--chain-loops", "N", "passes through the chain (default 0 = until stopped)", |o, v| {
        o.chain_loops = Some(whole("--chain-loops", v, 0, i32::MAX.into())? as i32);
        Ok(())
    });
    c.add(
        "--snr",
        "DB",
        "add noise at this signal-to-noise ratio",
        gen("--snr", |o, v| (o.gen.snr_db, o.gen.noise) = (v, true)),
    );
    c.add(
        "--dc",
        "I:Q",
        "DC offset",
        pairs("--dc wants A:B", |o, p| ((o.gen.dc_i, o.gen.dc_q), o.have_gen) = (p, true)),
    );
    c.add(
        "--iq",
        "GAIN_DB:PHASE_DEG",
        "I/Q imbalance",
        pairs("--iq wants A:B", |o, p| ((o.gen.iq_gain_db, o.gen.iq_phase_deg), o.have_gen) = (p, true)),
    );
    c.add("--linewidth", "HZ", "phase noise linewidth", gen("--linewidth", |o, v| o.gen.linewidth = v));
    c.add("--gen-out", "PREFIX", "write to a file and exit (format via --record-format)", |o, v| {
        o.gen_out = Some(v.into());
        Ok(())
    });
    c.add("--gen-sample", "cf32|ci16|ci8|cu8", "file sample format (default cf32)", |o, v| {
        const ALL: [SampleFormat; 4] = [SampleFormat::Cf32, SampleFormat::Ci16, SampleFormat::Ci8, SampleFormat::Cu8];
        let f = parse_format_name(v).filter(|(f, big_endian)| !big_endian && ALL.contains(f));
        o.gen_sample = f.ok_or("--gen-sample wants cf32, ci16, ci8 or cu8")?.0;
        Ok(())
    });
    c.add("--gen-duration", "T", "file length (default 1 s), or how long --tx transmits", |o, v| {
        o.gen_seconds = parse_si(v).ok_or("bad value for --gen-duration")?;
        Ok(())
    });
    c.add("--gen-pulses", "N", "file length in pulses, plays, sweeps or chain passes", |o, v| {
        o.gen_events = whole("--gen-pulses", v, 0, i64::MAX)?;
        Ok(())
    });
    c.add(
        "--gen-annotate",
        "",
        "SigMF: one annotation per pulse, play, sweep or chain item",
        flag(|o| o.gen_annotate = true),
    );
    c.add("--tx", "", "TRANSMIT with a USRP or a Sidekiq until Ctrl+C (or --gen-duration)", flag(|o| o.have_tx = true));
    c.add(
        "--tx-device",
        "DEV",
        "the transmitter: uhd[:ARGS] | skiq[:SERIAL|#N] (default uhd)\n\
         e.g. --tx-device uhd:serial=31A2B3C  --tx-device skiq  --tx-device skiq:#0",
        |o, v| {
            let (driver, args) = device(v);
            if *driver != "uhd" && *driver != "skiq" {
                return Err("--tx-device: use uhd or skiq".into());
            }
            (o.tx.driver, o.tx.args) = (driver.into(), args.into());
            Ok(())
        },
    );
    c.add(
        "--tx-gain",
        "DB",
        "transmit gain (default 0); Sidekiq: dB above the most attenuation, so 0 is the lowest power",
        |o, v| {
            o.tx.gain = parse_si(v).ok_or("bad value for --tx-gain")?;
            Ok(())
        },
    );
    c.add(
        "--tx-args",
        "ARGS",
        "the transmitter's device args (USRP: e.g. serial=31A2B3C; Sidekiq: serial or #N;\n\
         default: the first device found)",
        text(|o| &mut o.tx.args),
    );
    c.add(
        "--tx-antenna",
        "NAME",
        "transmit port (USRP: e.g. TX/RX, default the channel's first; Sidekiq: e.g. \"J1 (TX A1)\",\n\
         default handle A1 on its port)",
        text(|o| &mut o.tx.antenna),
    );
    c.add(
        "--tx-dry-run",
        "",
        "show what --tx would transmit, check the limits, and exit",
        flag(|o| (o.have_tx, o.tx_dry_run) = (true, true)),
    );
    c.add(
        "--tx-confirm",
        "",
        "transmit without asking (needed when stdin is not a terminal)",
        flag(|o| o.tx_confirmed = true),
    );
    c.add("--tx-max-gain", "DB", "refuse a higher transmit gain, also in the GUI (env WVT_TX_MAX_GAIN)", |o, v| {
        o.tx_limits.max_gain = Some(parse_si(v).ok_or("bad value for --tx-max-gain")?);
        Ok(())
    });
    c.add("--tx-allow", "LO:HI,..", "transmit only inside these bands, also in the GUI (env WVT_TX_ALLOW)", |o, v| {
        o.tx_limits.allow = parse_bands(v).map_err(|e| format!("--tx-allow: {e}"))?;
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_name_twice() {
        assert_eq!(table().duplicates(), [""; 0]);
    }
    #[test]
    fn parses() {
        let parse = |line: &str| {
            let mut o = Options::new(&Config::default());
            let args: Vec<_> = line.split(' ').map(Into::into).collect();
            table().parse(&args, &mut o).map(|p| (o, p))
        };
        let (o, p) = parse("a.cu8 -r 2.4M --chan -1k:5k --sweep -4k:4k --sweep-shape tri b.cu8").unwrap();
        assert_eq!((o.file.rate, o.chan, p.len()), (Some(2.4e6), Some((-1e3, 5e3)), 2));
        assert_eq!((o.gen.f_sweep, o.gen.f_from, o.have_sweep), (SweepShape::Triangle, -4e3, true));
        let (o, _) = parse("--help --nonsense").unwrap();
        assert_eq!(o.action, Some(Action::Help));
        let error = |line| parse(line).err().unwrap();
        assert_eq!(error("--nonsense"), "unknown option --nonsense (try --help)");
        assert_eq!(error("-r"), "--rate needs a value");
        assert_eq!(error("--seed abc"), "--seed wants a whole number from 0 to 4294967295 (got 'abc')");
        assert_eq!(error("--segment 5:4"), "--segment end must be after its start");
    }
}
