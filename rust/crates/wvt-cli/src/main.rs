//! wvt-rs: the functions of wvt that need no window, and with the feature `window` the viewer of
//! recordings and live streams. It takes the options of wvt and gives the same files, texts and
//! exit codes.
mod cli;
mod config;
#[cfg(windows)]
mod console;
mod file_runs;
mod interrupt;
mod live_runs;
mod options;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use bstr::{BStr, BString, ByteSlice};
use wvt_audio::demod::{AudioMode, AudioParams, Deemphasis};
use wvt_common::num::{fmt_f, fmt_si, parse_si};
use wvt_common::{log, log_debug, log_error, log_info, log_warn, os};
use wvt_io::meta::guess_meta;
use wvt_io::recorder::{OutputName, RecordConfig};
use wvt_live::device::{self, DeviceInfo};
use wvt_live::publish::PublishConfig;
use wvt_live::signals::LiveSignals;
use wvt_live::transmit::TxConfig;
use wvt_net::format;
use wvt_siggen::file_job::{FileGenConfig, Length};
use wvt_siggen::params::GenMode;
use wvt_siggen::{chain, tx_limits::TxLimits};

use cli::bytes;
use config::{Config, Dir, FileArgs, GpuMode};
use options::{Action, Options, Tx, WriteTo, BARE_WRITE_CONFIG};

/// The exit status of a run that failed; the reason is in the log.
#[derive(Debug, PartialEq, Eq)]
pub struct Exit(i32);
impl Exit {
    fn error(code: i32, component: &str, why: impl std::fmt::Display) -> Exit {
        log_error!(component, "{why}");
        Exit(code)
    }
}
type Run = Result<(), Exit>;

/// A mistake on the command line.
fn usage(why: impl std::fmt::Display) -> Exit {
    Exit::error(2, "main", why)
}

/// To the terminal. When the reader is gone (`wvt-rs --help | head`), nobody wants the rest.
fn print(text: impl AsRef<[u8]>) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_ref()).and_then(|()| out.flush());
}

fn env(name: &str) -> Option<BString> {
    std::env::var_os(name).map(|v| bytes(&v)).filter(|v| !v.is_empty())
}

/// wvt.app has its own copy of UHD, which does not look for the FPGA images in the folder of
/// Homebrew; and a program that Finder starts has no variables of the shell. Without
/// UHD_IMAGES_DIR, the first usual folder that exists (issue #135).
#[cfg(all(target_os = "macos", feature = "uhd"))]
fn default_uhd_images() {
    if env("UHD_IMAGES_DIR").is_some() {
        return;
    }
    let own = os::home_dir().map(|h| os::join(h, "Library/Application Support/wvt/uhd_images"));
    let usual = ["/opt/homebrew/share/uhd/images", "/usr/local/share/uhd/images"].map(BString::from);
    if let Some(dir) = own.into_iter().chain(usual).find(|d| os::to_path(d).is_dir()) {
        std::env::set_var("UHD_IMAGES_DIR", os::to_path(&dir).as_os_str());
    }
}

fn main() -> ExitCode {
    #[cfg(windows)]
    console::init();
    // Before the first thread, because it changes the environment.
    #[cfg(all(target_os = "macos", feature = "uhd"))]
    default_uhd_images();
    let run = run(std::env::args_os().collect());
    log::shutdown();
    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(Exit(code)) => ExitCode::from(code as u8),
    }
}

/// The configuration, and where it came from.
#[derive(Default)]
struct Setup {
    cfg: Config,
    dir: Dir,
    /// The file that was read.
    file: Option<BString>,
    none: bool,
}
/// Reads the configuration file. It comes before the options and the log, whose folder it
/// can set. The warnings and the error are for the log.
fn read_config(args: &mut Vec<OsString>, s: &mut Setup) -> Result<Vec<String>, String> {
    let given = FileArgs::take(args)?;
    s.none = given.none;
    let program = os::executable_dir();
    s.dir = Dir::find(given.dir.as_ref().map(|d| d.as_ref()), program.as_ref().map(|d| d.as_ref()))?;
    let Some((file, required)) = given.path(&s.dir).filter(|_| !s.none) else { return Ok(Vec::new()) };
    if !required && !os::to_path(&file).exists() {
        return Ok(Vec::new());
    }
    let read = Config::load(file.as_ref());
    s.file = Some(file);
    match read {
        Ok((cfg, warnings)) => {
            s.cfg = cfg;
            Ok(warnings)
        }
        Err(e) if required => Err(e),
        Err(e) => Ok(vec![e]), // the default file is there, but it cannot be read
    }
}

fn run(all: Vec<OsString>) -> Run {
    let mut args = all.clone();
    let mut setup = Setup::default();
    let read = read_config(&mut args, &mut setup);
    let cfg = &setup.cfg;
    let mut o = Options::new(cfg);
    if let Some(e) = env("WVT_SCALE") {
        match parse_si(&e).filter(|s| (0.5..=4.0).contains(s)) {
            Some(s) => o.scale = s as f32,
            None => log_warn!("main", "WVT_SCALE={e} is not a number from 0.5 to 4; using 1"),
        }
    }

    // The options of the log come out first, so that the rest of the parse is logged.
    let words: Vec<BString> = all.iter().map(|a| bytes(a)).collect();
    let mut lc = log::Config {
        command_line: bstr::join(" ", &words).into(),
        build: env!("WVT_BUILD").into(),
        features: log::Features {
            rtlsdr: cfg!(feature = "rtlsdr"),
            uhd: cfg!(feature = "uhd"),
            audio: wvt_audio::output::BUILT,
        },
        ..Default::default()
    };
    log::parse_args(&mut args, &mut lc).map_err(usage)?;
    if lc.dir.is_empty() && !cfg.log_folder.is_empty() && env("WVT_LOG_DIR").is_none() {
        lc.dir = os::expand_home(&cfg.log_folder);
    }
    let log_dir = lc.dir.clone();
    log::init(lc);
    for w in read.map_err(|e| Exit::error(2, "config", e))? {
        log_warn!("config", "{w}");
    }
    let dir = &setup.dir;
    if dir.path.is_empty() {
        log_debug!("config", "no config folder");
    } else {
        log_info!("config", "config folder {} ({})", dir.path, dir.why);
    }
    if let Some(note) = dir.unused_note() {
        log_info!("config", "{note}");
    }
    match &setup.file {
        _ if setup.none => log_info!("config", "no configuration file (--no-config)"),
        None => log_debug!("config", "no configuration file; built-in defaults"),
        Some(f) => log_info!("config", "read {f}: {} settings", cfg.origin.len()),
    }
    if let Some(e) = env("WVT_GPU") {
        match GpuMode::parse(&e) {
            Some(m) => o.gpu = m,
            None => log_warn!("main", "WVT_GPU={e} is not auto, on or off; using auto"),
        }
    }

    // --write-config without FILE: the parser wants a value, so give it a marker.
    let mut options = Vec::with_capacity(args.len());
    let mut it = args.into_iter().skip(1).peekable();
    while let Some(a) = it.next() {
        let bare = a == "--write-config"
            && it.peek().is_none_or(|n| {
                let n = bytes(n);
                n.starts_with(b"-") && n.len() > 1
            });
        options.push(a);
        if bare {
            options.push(BARE_WRITE_CONFIG.into());
        }
    }
    let table = options::table();
    let files = table.parse(&options, &mut o).map_err(usage)?;
    match o.action {
        Some(Action::Help) => {
            print(table.help(
                "usage: wvt-rs [options] [file]\n\n\
                 The functions of wvt that need no window: --analyze-out, --extract-out, --audio-out, --gen-out,\n\
                 --no-gui with --record or --publish, and the lists; and the window for recordings, live\n\
                 streams, the analysis and the signal generator, if wvt-rs is built with it. The options are those\n\
                 of wvt.\n",
            ));
            return Ok(());
        }
        Some(Action::ListZmqFormats) => return list_formats(dir.path.as_ref(), &cfg.zmq_format),
        Some(Action::ListDevices) => {
            list_devices(cfg);
            return Ok(());
        }
        Some(Action::ListAudioDevices) => {
            let all = wvt_audio::output::devices().map_err(|e| Exit::error(1, "main", e))?;
            for d in all {
                print(format!("{}{}\n", d.name, if d.is_default { "  (default)" } else { "" }));
            }
            return Ok(());
        }
        None => {}
    }
    // The file, the environment and the options each only add limits.
    let mut from_env = TxLimits::default();
    from_env.add_env(env).map_err(usage)?;
    let from_file = TxLimits { max_gain: cfg.tx_max_gain_db, allow: cfg.tx_allow.clone(), none: false };
    let limits = from_file.strictest(&from_env).strictest(&o.tx_limits);

    if let Some(to) = &o.write_config {
        return write_config(cfg, dir, to, o.force);
    }
    if o.show_config {
        show_config(&setup, &o, &limits, &words, log_dir);
        return Ok(());
    }
    prepare_generator(&mut o)?;
    if o.gen_out.is_some() || o.have_tx {
        return generate_or_transmit(&o, cfg, &limits);
    }
    let publish = prepare_device(&mut o, &setup)?;
    run_files_and_streams(&setup, &o, &limits, files.last().map(|f| f.as_ref()), publish)
}

// ---- the lists and the configuration --------------------------------------------------

/// Each message format of the folder, its errors and warnings; "*" marks the one that
/// zmq.format selects. An error in a file is a failure, so that a script can check it.
fn list_formats(dir: &BStr, selected: &str) -> Run {
    let list = format::scan(dir);
    let id = if format::is_builtin_id(selected) { "wvt" } else { selected };
    let chosen = format::find(&list, id).map(|e| e.id.clone());
    let mut out = BString::default();
    let _ = writeln!(
        out,
        "ZMQ message formats ({}):",
        if dir.is_empty() { BStr::new("no config folder: the built-in format only") } else { dir }
    );
    let mut errors = false;
    for e in &list {
        let mark = if chosen.as_ref() == Some(&e.id) { "*" } else { " " };
        let builtin = e.format.as_ref().is_ok_and(|f| f.is_builtin());
        let name = if builtin { "the wvt stream (built-in)" } else { &e.name };
        let _ = writeln!(out, "{mark} {:<22} {name}", e.id);
        if !e.path.is_empty() {
            let _ = writeln!(out, "      file:  {}", e.path);
        }
        match &e.format {
            Err(why) => {
                let _ = writeln!(out, "      error: {why}");
                errors = true;
            }
            Ok(f) => {
                let _ = writeln!(out, "      {}", f.summary());
                for w in &e.warnings {
                    let _ = writeln!(out, "      warning: {w}");
                }
            }
        }
    }
    let found = list.iter().find(|e| Some(&e.id) == chosen.as_ref());
    let _ = match found {
        None => writeln!(out, "zmq.format {selected}: no such format"),
        Some(e) if e.format.is_err() => writeln!(out, "zmq.format {selected}: the file has an error"),
        Some(_) => writeln!(out, "* = zmq.format, the default of --device zmq"),
    };
    print(out);
    if errors || found.is_none() {
        Err(Exit(1))
    } else {
        Ok(())
    }
}

fn list_devices(cfg: &Config) {
    let mut devices = device::enumerate(None);
    cfg.apply_zmq_address(&mut devices);
    for d in &devices {
        let p = cfg.profile_for(d).map_or(String::new(), |p| format!("   [config sdr.{}]", p.index));
        print(format!("{:<8} {:<28} {}{p}\n", d.driver, d.args, d.label));
    }
    print("\nGPUs (--gpu-device N):\n");
    for gpu in wvt_gpu::list_devices() {
        print(format!("  {gpu}\n"));
    }
}

fn write_config(cfg: &Config, dir: &Dir, to: &WriteTo, force: bool) -> Run {
    // The values of the file over the defaults; not the environment or the options.
    let text = cfg.file_text();
    let out = match to {
        WriteTo::Terminal => {
            print(text);
            return Ok(());
        }
        WriteTo::File(f) => os::expand_home(f),
        WriteTo::Default if dir.path.is_empty() => os::join(os::user_config_dir(), "wvt.conf"),
        WriteTo::Default => os::join(&dir.path, "wvt.conf"),
    };
    if os::to_path(&out).exists() && !force {
        return Err(Exit::error(2, "config", format!("{out} exists; add --force to replace it")));
    }
    let folder = os::dir_part(&out);
    if !folder.is_empty() {
        os::make_dirs(folder).map_err(|e| Exit::error(1, "config", e))?;
    }
    let written = std::fs::write(os::to_path(&out), text);
    written.map_err(|_| Exit::error(1, "config", format!("cannot write {out}")))?;
    log::status("config", format_args!("wrote {out}"));
    Ok(())
}

/// The values in effect, and where each came from.
fn show_config(s: &Setup, o: &Options, limits: &TxLimits, words: &[BString], log_dir: BString) {
    let given = |opt: &str| {
        let with_value = format!("{opt}=");
        words[1..].iter().any(|a| *a == opt || a.starts_with(with_value.as_bytes()))
    };
    let mut from: BTreeMap<&str, String> = BTreeMap::new();
    for (key, var, opt) in [
        ("ui.scale", "WVT_SCALE", "--scale"),
        ("ui.geometry", "", "--geometry"),
        ("gpu", "WVT_GPU", "--gpu"),
        ("gpu.device", "", "--gpu-device"),
        ("log.folder", "WVT_LOG_DIR", "--log-dir"),
        ("recording.format", "", "--record-format"),
        ("recording.sample", "", "--record-sample"),
        ("recording.max_seconds", "", "--record-duration"),
        ("siggen.format", "", "--record-format"),
        ("blue.type", "", "--blue-type"),
        ("blue.frame_size", "", "--blue-frame"),
        ("siggen.sample", "", "--gen-sample"),
        ("export.band_sample", "", "--extract-format"),
        ("zmq.ttl", "", "--publish-ttl"),
        ("publish.format", "", "--publish-format"),
    ] {
        if given(opt) {
            from.insert(key, opt.into());
        } else if !var.is_empty() && env(var).is_some() {
            from.insert(key, format!("${var}"));
        }
    }
    for (key, var, opt) in
        [("tx.max_gain_db", "WVT_TX_MAX_GAIN", "--tx-max-gain"), ("tx.allow", "WVT_TX_ALLOW", "--tx-allow")]
    {
        if env(var).is_some() || given(opt) {
            from.insert(key, "the strictest of the file, the environment and the options".into());
        }
    }
    let cfg = &s.cfg;
    let eff = Config {
        ui_scale: o.scale.into(),
        ui_size: o.size,
        gpu: o.gpu,
        gpu_device: o.gpu_device,
        log_folder: if log_dir.is_empty() { env("WVT_LOG_DIR").unwrap_or_default() } else { log_dir },
        recording_container: o.container,
        recording_cf32: o.cf32,
        recording_max_seconds: o.max_seconds,
        siggen_container: if o.container_given { o.container } else { cfg.siggen_container },
        blue: o.blue,
        siggen_sample: o.gen_sample,
        export_band_ci16: o.extract_ci16,
        zmq_ttl: o.publish_ttl,
        publish_format: o.publish_format.clone().unwrap_or_else(|| cfg.publish_format.clone()),
        tx_max_gain_db: limits.max_gain,
        tx_allow: limits.allow.clone(),
        tx_none: limits.none,
        ..cfg.clone()
    };
    let mut out = BString::default();
    let dir = &s.dir;
    let _ = match dir.path.is_empty() {
        true => writeln!(out, "# config folder: none"),
        false => writeln!(out, "# config folder: {} ({})", dir.path, dir.why),
    };
    if let Some(note) = dir.unused_note() {
        let _ = writeln!(out, "# {note}");
    }
    let _ = match &s.file {
        _ if s.none => writeln!(out, "# configuration file: none (--no-config)"),
        None => writeln!(out, "# configuration file: none"),
        Some(f) => writeln!(out, "# configuration file: {f}"),
    };
    out.extend_from_slice(&eff.show_text(&from));
    print(out);
}

// ---- the signal generator -------------------------------------------------------------

/// Completes the waveform: the tuning, a chain and a playback.
fn prepare_generator(o: &mut Options) -> Run {
    let file = o.file;
    let p = &mut o.gen;
    p.fc = file.fc.unwrap_or(p.fc);
    p.rate = file.rate.unwrap_or(p.rate);
    if o.have_sweep && !matches!(p.mode, GenMode::Cw | GenMode::Pulsed) {
        return Err(usage("the sweep options need --gen cw or --gen pulsed"));
    }
    if !o.chain_file.is_empty() || !o.chain_adds.is_empty() {
        if o.have_sweep || !o.play_file.is_empty() {
            return Err(usage("--chain and --chain-add can't be combined with --play or a sweep"));
        }
        p.mode = GenMode::Chain;
        if !o.chain_file.is_empty() {
            chain::load(&o.chain_file, p).map_err(usage)?;
            p.rate = file.rate.unwrap_or(p.rate);
            p.fc = file.fc.unwrap_or(p.fc);
        }
        for spec in &o.chain_adds {
            add_to_chain(spec.as_ref(), o.file.rate, o.file.fc, p)?;
        }
        p.chain_loops = o.chain_loops.unwrap_or(p.chain_loops);
    }
    if !o.play_file.is_empty() {
        // As recorded, unless -r, -c or --offset say otherwise.
        let m = guess_meta(&os::expand_home(&o.play_file));
        if file.fmt.is_none() {
            m.readable().map_err(|e| usage(format!("--play: {e}; -f FMT reads it anyway")))?;
        }
        p.play_path.clone_from(&m.data_path);
        m.apply(&mut p.play_fp);
        if let Some((fmt, big_endian)) = file.fmt {
            (p.play_fp.fmt, p.play_fp.big_endian) = (fmt, big_endian);
        }
        p.play_fp.header_bytes = file.header.unwrap_or(p.play_fp.header_bytes);
        p.play_fp.swap_iq = file.swap_iq;
        p.play_rate = if o.play_rate > 0.0 { o.play_rate } else { m.rate.unwrap_or(0.0) };
        if file.rate.is_none() && p.play_rate > 0.0 {
            p.rate = p.play_rate;
        }
        p.fc = file.fc.or(m.fc).unwrap_or(p.fc);
        if !o.have_offset {
            p.offset = 0.0;
        }
    }
    Ok(())
}

/// --chain-add PATH[@OFFSET][:N]
fn add_to_chain(spec: &BStr, rate: Option<f64>, fc: Option<f64>, p: &mut wvt_siggen::params::WaveformParams) -> Run {
    let (mut path, mut repeats) = (spec, 1);
    if let Some((head, n)) = spec.rsplit_once_str(":") {
        if !n.is_empty() && n.iter().all(u8::is_ascii_digit) {
            let count = n.to_str().ok().and_then(|n| n.parse().ok()).filter(|n| *n >= 1);
            repeats = count.ok_or_else(|| {
                usage(format!(
                    "--chain-add: the repeat count N in PATH:N must be a whole number from 1 to {} (got '{}')",
                    i32::MAX,
                    n.as_bstr()
                ))
            })?;
            path = head.as_bstr();
        }
    }
    let mut offset = None;
    if let Some((head, off)) = path.rsplit_once_str("@") {
        let v = parse_si(off);
        let want = "--chain-add wants PATH[@OFFSET][:N], e.g. b13.sigmf-meta@250k:3";
        offset = Some(v.ok_or_else(|| usage(want))?);
        path = head.as_bstr();
    }
    let meta = guess_meta(&os::expand_home(path));
    if p.chain.is_empty() {
        // The first recording sets the rate and the center.
        p.rate = rate.or(meta.rate).unwrap_or(p.rate);
        p.fc = fc.or(meta.fc).unwrap_or(p.fc);
    }
    meta.readable().map_err(|e| usage(format!("--chain-add: {e}")))?;
    let (mut item, note) = chain::make_item(path, p);
    item.offset = offset.unwrap_or(item.offset);
    item.repeats = repeats;
    log_info!("main", "chain item {}: {} ({note})", p.chain.len() + 1, item.path);
    p.chain.push(item);
    Ok(())
}

fn generate_or_transmit(o: &Options, cfg: &Config, limits: &TxLimits) -> Run {
    let p = &o.gen;
    if o.gen_out.is_some() && o.have_tx {
        return Err(usage("use either --gen-out or --tx"));
    }
    let checked = p.check();
    for w in &checked.warnings {
        log_warn!("main", "{w}");
    }
    if !checked.ok() {
        for e in &checked.errors {
            log_error!("main", "{e}");
        }
        return Err(Exit(2));
    }
    let Some(prefix) = &o.gen_out else { return transmit(o, limits) };
    if o.gen_events > 0 && p.mode == GenMode::Cw && !p.sweeping() {
        return Err(usage("--gen-pulses needs --gen pulsed, --play, a chain or a sweep"));
    }
    let length = match o.gen_events {
        0 => Length::Seconds(if o.gen_seconds > 0.0 { o.gen_seconds } else { 1.0 }),
        n => Length::Events(n),
    };
    let rec = RecordConfig {
        name: OutputName::Prefix(prefix.clone()),
        container: if o.container_given { o.container } else { cfg.siggen_container },
        blue: o.blue.layout(),
        ..Default::default()
    };
    file_runs::generate(p, &FileGenConfig { rec, fmt: o.gen_sample, length, annotate: o.gen_annotate })
}

/// Checks the limits, shows what goes out, and asks before it does.
fn transmit(o: &Options, limits: &TxLimits) -> Run {
    let (p, tx) = (&o.gen, &o.tx);
    limits.check_gain(tx.gain).and_then(|()| limits.check_freq(p.fc, p.rate)).map_err(|e| Exit::error(2, "tx", e))?;
    let plan = tx_plan(o, tx, limits);
    if o.tx_dry_run {
        print(format!("--tx would transmit (dry run: no device is opened):\n{plan}"));
        return Ok(());
    }
    print(format!("wvt is about to TRANSMIT:\n{plan}"));
    if !o.tx_confirmed {
        if !std::io::stdin().is_terminal() {
            let why = "stdin is not a terminal, so wvt cannot ask: add --tx-confirm to transmit from a script";
            return Err(Exit::error(2, "tx", why));
        }
        print("Type yes to transmit: ");
        let mut answer = String::new();
        // An answer that cannot be read is not a yes.
        let _ = std::io::stdin().read_line(&mut answer);
        if !matches!(answer.as_str(), "yes\n" | "yes\r\n") {
            log::status("tx", format_args!("not transmitting"));
            return Err(Exit(1));
        }
    }
    let external = tx.driver == "skiq" && o.dev.ext_ref && o.dev.reference.is_empty();
    let cfg = TxConfig {
        driver: tx.driver.to_string(),
        args: tx.args.to_string(),
        antenna: tx.antenna.clone(),
        fc: p.fc,
        rate: p.rate,
        gain: tx.gain,
        channel: tx.channel as i32,
        reference: if external { "external".into() } else { o.dev.reference.clone() },
        ..Default::default()
    };
    live_runs::transmit(p, &cfg, limits, o.gen_seconds)
}
fn tx_plan(o: &Options, tx: &Tx, limits: &TxLimits) -> String {
    let p = &o.gen;
    let hz = |f: f64| fmt_si(f, "Hz", 9);
    let sidekiq = tx.driver == "skiq";
    let length = if o.gen_seconds > 0.0 {
        fmt_si(o.gen_seconds, "s", 6)
    } else if p.mode == GenMode::Chain && p.chain_loops > 0 {
        format!("{} chain passes", p.chain_loops)
    } else {
        "until Ctrl+C".into()
    };
    let device = match (tx.args.is_empty(), sidekiq) {
        (true, true) => "the first Sidekiq found".into(),
        (true, false) => "the first USRP found".into(),
        (false, true) => format!("Sidekiq {}", tx.args),
        (false, false) => format!("USRP {}", tx.args),
    };
    let antenna = if tx.antenna.is_empty() { "default".into() } else { tx.antenna.to_string() };
    let (port, channel) =
        if sidekiq { ("port", String::new()) } else { ("antenna", format!(", channel {}", tx.channel)) };
    let (lo, hi) = (p.fc - p.rate / 2.0, p.fc + p.rate / 2.0);
    let above = if sidekiq { " above the most attenuation" } else { "" };
    format!(
        "  signal     {}\n  frequency  {} (center {}, band {} to {})\n  rate       {}\n  gain       {} dB{above}\n  \
         device     {device}, {port} {antenna}{channel}\n  duration   {length}\n  limits     {limits}\n",
        p.describe(),
        hz(p.fc + p.offset),
        hz(p.fc),
        hz(lo),
        hz(hi),
        fmt_si(p.rate, "S/s", 6),
        fmt_f(tx.gain, 2),
    )
}

// ---- files and streams ----------------------------------------------------------------

/// Completes the device settings from the configuration, and checks the addresses and the
/// formats of the network. Gives the settings of --publish.
fn prepare_device(o: &mut Options, setup: &Setup) -> Result<Option<PublishConfig>, Exit> {
    let (cfg, dir) = (&setup.cfg, &setup.dir.path);
    // --no-gui --record without --device records from sdr.default.
    if !o.have_device && o.no_gui && (o.record.is_some() || o.publish.is_some()) && !cfg.sdr_default.is_empty() {
        let profile = cfg.default_profile().and_then(|p| config::sdr_driver(p.kind.as_bytes()));
        let devices = device::enumerate(config::sdr_driver(&cfg.sdr_default).or(profile));
        let want = &cfg.sdr_default;
        if let Some(d) = cfg.default_device(&devices) {
            (o.dev.driver, o.dev.args) = (d.driver.clone(), d.args.clone());
            o.have_device = true;
            log_info!("config", "sdr.default {want}: {}", d.label);
        } else {
            log_warn!("config", "sdr.default {want}: no such device found");
        }
    }
    // The format and the address are checked here for a clear message.
    if o.publish_format.is_some() && o.publish.is_none() {
        return Err(usage("--publish-format is for --publish"));
    }
    let publish = match &o.publish {
        None => None,
        Some(address) => {
            let id = o.publish_format.as_ref().unwrap_or(&cfg.publish_format);
            let from = if o.publish_format.is_some() { "" } else { " (publish.format in the configuration file)" };
            let format = format::resolve(dir, id).and_then(|f| f.check_publish().map(|()| f));
            let format = format.map_err(|e| usage(format!("{e}{from}")))?;
            format.publish_target(address).map_err(|e| usage(format!("--publish: {e}")))?;
            Some(PublishConfig { address: address.clone(), ttl: o.publish_ttl, format })
        }
    };
    let zmq = o.have_device && o.dev.driver == "zmq";
    if o.zmq_format.is_some() && !zmq {
        return Err(usage("--zmq-format is for --device zmq"));
    }
    if zmq {
        // A stream has the tuning of its source.
        let id = o.zmq_format.as_ref().unwrap_or(&cfg.zmq_format);
        let from = if o.zmq_format.is_some() { "" } else { " (zmq.format in the configuration file)" };
        let f = format::resolve(dir, id).map_err(|e| usage(format!("{e}{from}")))?;
        log_info!("main", "ZMQ format {}: {}", f.id, f.summary());
        // zmq.address is for the built-in format; a format file has its own address.
        if o.dev.args.is_empty() && f.is_builtin() {
            o.dev.args.clone_from(&cfg.zmq_address);
        }
        let target = f.subscribe_target(&o.dev.args).map_err(|e| usage(format!("--device zmq: {e}")))?;
        if o.file.fc.is_some() || o.file.rate.is_some() || !o.given.is_empty() {
            return Err(usage(
                "--device zmq takes the frequency, rate and gain from the source: drop -c, -r, --gain and the other \
                 device options",
            ));
        }
        if let Some(p) = &publish {
            if format::publish_reaches_subscriber(&f, &o.dev.args, &p.format, &p.address) {
                return Err(usage(format!(
                    "--publish {} would send the stream back to this wvt (--device zmq receives on {target})",
                    p.address
                )));
            }
        }
        o.dev.format = f;
    }
    if o.have_device {
        let profile = apply_profile(o, cfg);
        let siggen = o.dev.driver == "siggen" && o.have_gen; // it listens where the generator plays
        o.dev.fc = o.file.fc.unwrap_or(if siggen { o.gen.fc } else { o.dev.fc });
        o.dev.rate = if siggen { o.gen.rate } else { o.file.rate.unwrap_or(o.dev.rate) };
        let wide = ["uhd", "bb", "skiq"].contains(&o.dev.driver.as_str());
        if wide && o.file.rate.is_none() && profile.is_none_or(|p| p.rate.is_none()) {
            o.dev.rate = 10e6;
        }
        if o.dev.driver == "bb" {
            // A reference level in place of a gain
            if o.dev.agc {
                return Err(usage("the BB60 has no automatic gain: use --ref-level DBM"));
            }
            if !o.given.contains(&"gain") && profile.is_none_or(|p| p.ref_level_dbm.is_none()) {
                o.dev.gain = -20.0;
            }
            let rate = device::snap_sample_rate("bb", o.dev.rate);
            if (rate - o.dev.rate).abs() > 1.0 {
                let (asked, rate) = (fmt_si(o.dev.rate, "S/s", 6), fmt_si(rate, "S/s", 6));
                log_warn!("main", "BB60 rate {asked}: using {rate} (40 MS/s divided by a power of 2)");
            }
            o.dev.rate = rate;
        }
    }
    Ok(publish)
}

/// Uses the profile of the configuration for the device, if there is one; the options win over it.
fn apply_profile<'a>(o: &mut Options, cfg: &'a Config) -> Option<&'a config::SdrProfile> {
    let dev = &mut o.dev;
    if !cfg.sdrs.iter().any(|p| config::sdr_driver(p.kind.as_bytes()) == Some(&dev.driver)) {
        return None;
    }
    // A profile for a model or a serial number needs what the scan knows.
    let listed = device::enumerate(Some(&dev.driver));
    let known = listed.into_iter().find(|d| config::same_device(d, &dev.driver, &dev.args));
    let info = known.unwrap_or_else(|| DeviceInfo {
        driver: dev.driver.clone(),
        args: dev.args.clone(),
        ..Default::default()
    });
    let p = cfg.profile_for(&info)?;
    let mut keep = o.given.clone();
    keep.extend(o.file.fc.map(|_| "fc"));
    keep.extend(o.file.rate.map(|_| "rate"));
    p.apply(dev, &keep);
    let label = if !info.label.is_empty() {
        info.label
    } else if dev.args.is_empty() {
        dev.driver.clone()
    } else {
        format!("{}:{}", dev.driver, dev.args)
    };
    log_info!("config", "using sdr.{} ({}) for {label}", p.index, p.kind);
    Some(p)
}

/// The audio channel: --chan, or the width of the mode at 0 Hz.
fn audio_params(o: &Options) -> AudioParams {
    let (offset, bw) = o.chan.unwrap_or((0.0, o.audio.mode.default_bw()));
    let deemphasis = if o.audio.mode == AudioMode::Wfm { Deemphasis::Us75 } else { o.audio.deemphasis };
    AudioParams { offset, bw, deemphasis, ..o.audio }
}

/// The options start with the values of the configuration file.
fn record_config(o: &Options, prefix: &BString) -> RecordConfig {
    RecordConfig {
        name: OutputName::Prefix(prefix.clone()),
        container: o.container,
        blue: o.blue.layout(),
        cf32: o.cf32,
        max_seconds: o.max_seconds,
        ..Default::default()
    }
}
fn run_files_and_streams(
    setup: &Setup,
    o: &Options,
    limits: &TxLimits,
    file: Option<&BStr>,
    publish: Option<PublishConfig>,
) -> Run {
    let audio = audio_params(o);
    let have = |s: &BString| !s.is_empty();
    if have(&o.analyze_out) {
        let (Some(kind), Some(file)) = (o.analyze, file) else {
            return Err(usage("--analyze-out needs --analyze KIND and a file"));
        };
        if o.analyze_annotate && kind != wvt_dsp::analysis::AnaKind::Detect {
            return Err(usage("--analyze-annotate needs --analyze detect"));
        }
        let json = o.analyze_json.unwrap_or_else(|| o.analyze_out.ends_with(b".json"));
        return file_runs::analyze(file, o, kind, json);
    }
    if o.analyze_json.is_some() {
        return Err(usage("--analyze-format needs --analyze-out"));
    }
    if have(&o.extract_out) {
        return file_runs::extract(file.ok_or_else(|| usage("--extract-out needs a file"))?, o);
    }
    if o.extract.is_some() || o.extract_band.is_some() {
        return Err(usage("--extract and --extract-band need --extract-out"));
    }
    if publish.is_some() && !o.have_device {
        return Err(usage("--publish needs --device"));
    }
    if publish.is_some() && have(&o.audio_out) {
        return Err(usage("--publish does not go with --audio-out"));
    }
    if have(&o.audio_out) {
        if o.have_device {
            return live_runs::audio(&o.dev, &audio, o.audio_out.as_ref(), o.max_seconds);
        }
        return file_runs::audio(file.ok_or_else(|| usage("--audio-out needs a file or --device"))?, o, audio);
    }
    if (o.record.is_some() || o.no_gui) && !o.have_device {
        return Err(usage("recording needs --device"));
    }
    if o.record_on_signal && o.record.is_none() {
        return Err(usage("--record-on-signal needs --record PREFIX"));
    }
    if o.live_detect && (!o.have_device || o.no_gui) {
        return Err(usage("--live-detect needs --device and a window"));
    }
    if o.signal_opt_given && !o.live_detect && !o.record_on_signal {
        return Err(usage("--signal-opt needs --live-detect or --record-on-signal"));
    }
    if o.no_gui {
        if o.record.is_none() && publish.is_none() {
            return Err(usage("--no-gui needs --record or --publish"));
        }
        let record = o.record.as_ref().map(|prefix| record_config(o, prefix));
        let (offset, half) = o.chan.map_or((0.0, o.dev.rate), |(offset, bw)| (offset, bw / 2.0));
        let signal = o
            .record_on_signal
            .then(|| live_runs::OnSignal { signals: LiveSignals::new(o.signal), band: (offset - half, offset + half) });
        return live_runs::headless(&o.dev, record, publish, signal);
    }
    if o.headless && !have(&o.screenshot) && !have(&o.session_out) {
        return Err(usage("--headless needs --screenshot or --session-out"));
    }
    window(setup, o, limits, file, publish)
}

#[cfg(not(feature = "window"))]
fn window(_: &Setup, _: &Options, _: &TxLimits, _: Option<&BStr>, _: Option<PublishConfig>) -> Run {
    Err(usage(
        "this wvt-rs is built without its window: use a function without one (--analyze-out, --extract-out, \
         --audio-out, --gen-out, --no-gui; see --help), or build it with --features window",
    ))
}
/// The devices of the window, as the configuration wants them.
#[cfg(feature = "window")]
#[derive(Debug)]
struct Devices(Config);
#[cfg(feature = "window")]
impl wvt_gui::DeviceBook for Devices {
    fn scan(&self) -> Vec<DeviceInfo> {
        let mut all = device::enumerate(None);
        self.0.apply_zmq_address(&mut all);
        all
    }
    fn choice(&self, all: &[DeviceInfo], first: bool) -> Option<usize> {
        let found = self.0.default_device(all).and_then(|d| all.iter().position(|a| a == d));
        if let (None, true, false, Some(d)) = (found, first, self.0.sdr_default.is_empty(), all.first()) {
            log_info!("config", "sdr.default {}: no such device found; using {}", self.0.sdr_default, d.label);
        }
        found
    }
    fn apply(&self, d: &DeviceInfo, c: &mut wvt_live::device::StreamConfig) -> bool {
        let Some(p) = self.0.profile_for(d) else { return false };
        p.apply(c, &[]);
        log_info!("config", "using sdr.{} ({}) for {}", p.index, p.kind, d.label);
        true
    }
}

/// Looks for the GPU: the analysis, its channel filter and the window can use it.
fn start_gpu(o: &Options) -> Run {
    let device = o.gpu_device.and_then(|d| d.try_into().ok());
    wvt_gpu::init(o.gpu, device).map_err(|e| Exit::error(1, "gpu", &e))
}

/// The window of the program: the viewer of recordings, and live streams.
#[cfg(feature = "window")]
fn window(setup: &Setup, o: &Options, limits: &TxLimits, file: Option<&BStr>, publish: Option<PublishConfig>) -> Run {
    let cfg = &setup.cfg;
    let suppression = (!o.suppress.is_empty()).then(|| file_runs::suppression(o.suppress.as_ref()));
    let suppression = suppression.and_then(|r| r.map_err(|e| log_error!("main", "--suppress: {e}")).ok());
    start_gpu(o)?;
    let whole = |v: i64, default: usize| usize::try_from(v).unwrap_or(default);
    let live = wvt_gui::LiveDefaults {
        book: std::sync::Arc::new(Devices(cfg.clone())),
        params: wvt_live::live::LiveParams {
            nfft: whole(cfg.live_fft_size, 2048),
            window: cfg.live_window,
            avg: cfg.live_avg.and_then(|a| usize::try_from(a).ok()).filter(|a| *a > 0),
            max_cols: whole(cfg.live_max_columns, 2048),
            rows_per_sec: cfg.live_rows_per_sec,
            density: cfg.live_density,
            density_decay: cfg.live_density_decay,
            ..Default::default()
        },
        history: whole(cfg.live_history_rows, 600),
        format_folder: setup.dir.path.clone(),
        format: cfg.zmq_format.clone(),
        address: cfg.zmq_address.clone(),
        record: record_config(o, &wvt_common::os::join(&cfg.recording_folder, &cfg.recording_name)),
        publish_format: cfg.publish_format.clone(),
        publish_ttl: cfg.zmq_ttl,
    };
    let pixels = |v: i64| u32::try_from(v).unwrap_or(0);
    let start = wvt_gui::Start {
        defaults: wvt_gui::Defaults {
            fft_size: whole(cfg.fft_size, 1024),
            window: cfg.fft_window,
            overlap_pct: cfg.fft_overlap_pct,
            colormap: cfg.colormap.clone(),
            db_min: cfg.db_min,
            db_max: cfg.db_max,
            snapshot_folder: cfg.snapshot_folder.clone(),
            recording_folder: cfg.recording_folder.clone(),
            audio_folder: cfg.audio_folder.clone(),
            blue: o.blue.layout(),
            band_ci16: o.extract_ci16,
        },
        live,
        generator: wvt_gui::GeneratorDefaults {
            file: FileGenConfig {
                rec: RecordConfig {
                    name: OutputName::Prefix(wvt_common::os::join(&cfg.siggen_folder, &cfg.siggen_name)),
                    container: if o.container_given { o.container } else { cfg.siggen_container },
                    blue: o.blue.layout(),
                    ..Default::default()
                },
                fmt: o.gen_sample,
                ..Default::default()
            },
            limits: limits.clone(),
        },
        open_generator: o.have_gen || o.open_gen,
        waveform: o.have_gen.then(|| o.gen.clone()),
        device: o.have_device.then(|| o.dev.clone()),
        record: o.record.as_ref().map(|prefix| record_config(o, prefix)),
        publish,
        detect: (o.live_detect || o.record_on_signal).then_some(o.signal),
        record_on_signal: o.record_on_signal,
        build: env!("WVT_BUILD").into(),
        scale: o.scale.clamp(0.5, 4.0),
        size: (pixels(o.size.0), pixels(o.size.1)),
        headless: o.headless,
        file: file.map(BStr::to_owned).unwrap_or_default(),
        overrides: wvt_gui::Overrides {
            format: o.file.fmt,
            rate: o.file.rate,
            fc: o.file.fc,
            header: o.file.header,
            swap_iq: o.file.swap_iq,
        },
        segment: (o.segment != (-1.0, -1.0)).then_some(o.segment),
        view: o.view,
        channel: o.chan,
        export: o.export_window,
        analysis: o.analyze.map(|kind| (kind, o.analyze_opts.to_string())),
        suppression,
        audio: wvt_gui::AudioStart {
            play: o.have_audio.then(|| audio_params(o)),
            device: o.audio_device.to_string(),
            volume_db: o.volume_db,
        },
        screenshot: o.screenshot.clone(),
        session_out: o.session_out.clone(),
    };
    #[cfg(windows)]
    console::release_own();
    if wvt_gui::run(start) {
        Ok(())
    } else {
        Err(Exit(1))
    }
}
