//! The window of wvt: the viewer of recordings, and live streams. `run` opens it, or draws it in memory for
//! `--headless`.
mod axis;
mod colormap;
mod dialogs;
#[cfg(target_os = "macos")]
mod finder;
mod history;
mod level_image;
mod offscreen;
mod plot;
mod points;
mod ui;
mod viewer;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bstr::{BStr, BString};
use egui::{ColorImage, Context, Event, ViewportCommand};
use wvt_common::{log, log_error, log_info, os};
use wvt_dsp::analysis::AnaKind;
use wvt_dsp::live_detect::SignalOptions;
use wvt_dsp::suppress::Settings;
use wvt_io::recorder::RecordConfig;
use wvt_io::snapshot::RgbImage;
use wvt_live::device::StreamConfig;
use wvt_live::publish::PublishConfig;
use wvt_siggen::params::WaveformParams;

use ui::App;
pub use ui::{About, AudioStart, DeviceBook, GeneratorDefaults, LiveDefaults};
pub use viewer::{Defaults, Overrides};
use viewer::{Viewer, Wake};

/// What the command line asks for.
#[derive(Debug, Clone, Default)]
pub struct Start {
    pub defaults: Defaults,
    pub live: LiveDefaults,
    pub generator: GeneratorDefaults,
    /// The git commit.
    pub build: String,
    /// The size of the interface; 1 = as the display wants it.
    pub scale: f32,
    pub size: (u32, u32),
    /// Draw in memory: no window, and no display.
    pub headless: bool,

    pub file: BString,
    pub overrides: Overrides,
    /// Seconds; -1 = the start or the end of the file.
    pub segment: Option<(f64, f64)>,
    pub view: Option<(f64, f64)>,
    /// Offset and bandwidth (Hz).
    pub channel: Option<(f64, f64)>,
    /// Open the export window, for the channel or the view.
    pub export: bool,
    pub audio: AudioStart,
    /// Open the Analysis window on this tab, with these settings (KEY=VALUE,...).
    pub analysis: Option<(AnaKind, String)>,
    /// Open the Suppression window with these settings.
    pub suppression: Option<Settings>,
    /// Open the generator window, with this waveform.
    pub open_generator: bool,
    pub waveform: Option<WaveformParams>,
    /// Stream from this device; there is no file then.
    pub device: Option<StreamConfig>,
    pub record: Option<RecordConfig>,
    pub publish: Option<PublishConfig>,
    /// Mark the signals of the stream.
    pub detect: Option<SignalOptions>,
    /// `record` waits for a signal.
    pub record_on_signal: bool,

    /// Write one of these when the plots are complete, and end. Empty = not.
    pub screenshot: BString,
    pub session_out: BString,
}

/// Until the window closes. False when something failed; the reason is in the log.
pub fn run(start: Start) -> bool {
    let done = if start.headless { headless(&start) } else { window(start) };
    let ok = done.unwrap_or_else(|e| {
        log_error!("main", "{e}");
        false
    });
    log_info!("main", "window closed, exiting");
    ok
}

/// The program between the frames.
struct Program {
    app: App,
    screenshot: BString,
    session_out: BString,
    frame: u32,
    idle: u32,
    ok: bool,
    done: bool,
}
#[derive(Debug, PartialEq)]
enum Next {
    Frame,
    /// `picture` wants this frame.
    Picture,
}

impl Program {
    fn new(start: &Start, ctx: &Context, renderer: String) -> Program {
        ui::style(ctx);
        let repaint = ctx.clone();
        let wake: Wake = Arc::new(move || repaint.request_repaint());
        let mut app =
            App::new(Viewer::new(start.defaults.clone(), wake), &start.live, &start.generator, !start.headless);
        app.about = About { build: start.build.clone(), renderer };
        if start.open_generator {
            app.siggen.open_with(start.waveform.as_ref());
        }
        let v = &mut app.viewer;
        if let Some(d) = &start.device {
            log_info!("main", "starting device {}{}{}", d.driver, if d.args.is_empty() { "" } else { ":" }, d.args);
            if app.live.start_with(d, v) {
                if let Some((offset, bw)) = start.channel {
                    (v.fs, v.fc) = (app.live.stats.rate, app.live.stats.fc);
                    v.set_channel(offset, bw);
                }
                let on_signal = start.record.as_ref().filter(|_| start.record_on_signal);
                if let Some(o) = start.detect {
                    app.live.detect(o, start.channel.is_some(), on_signal);
                }
                // The log has the reason when one of these fails.
                if let (Some(c), None) = (&start.record, on_signal) {
                    app.live.start_recording(c, v);
                }
                if let Some(c) = &start.publish {
                    app.live.start_publishing(c, v);
                }
            }
        } else if !start.file.is_empty() {
            log_info!("main", "opening {}", start.file);
            if let Some((t0, t1)) = start.segment {
                v.set_segment(t0, t1);
            }
            v.open(&start.file, &start.overrides);
            if let Some((t0, t1)) = start.view {
                v.set_view(t0, t1);
            }
            if let Some((offset, bw)) = start.channel {
                v.set_channel(offset, bw);
            }
            if start.export {
                app.export.open_for(&app.viewer);
            }
            app.restore();
            if let Some(settings) = &start.suppression {
                app.suppression.open_with(settings);
            }
            if let Some((tab, options)) = &start.analysis {
                if let Err(e) = app.analysis.open_on(*tab, options, app.viewer.fs) {
                    log_error!("main", "--analyze-opt: {e}");
                }
            }
        }
        let live = app.live.on.then_some(&app.live);
        app.audio.start(&start.audio, &mut app.viewer, live);
        let (screenshot, session_out) = (start.screenshot.clone(), start.session_out.clone());
        Program { app, screenshot, session_out, frame: 0, idle: 0, ok: true, done: false }
    }
    /// It ends by itself.
    fn automatic(&self) -> bool {
        !self.screenshot.is_empty() || !self.session_out.is_empty()
    }
    /// The next frame comes without an input.
    fn active(&self) -> bool {
        self.automatic() || self.app.busy() || self.app.snapshots.hides_pointer()
    }
    /// Takes the pointer away while a snapshot is made.
    fn filter(&self, events: &mut Vec<Event>) {
        if self.app.snapshots.hides_pointer() {
            let pointer = |e: &Event| {
                matches!(e, Event::PointerMoved(_) | Event::PointerButton { .. } | Event::MouseWheel { .. })
            };
            events.retain(|e| !pointer(e));
            events.push(Event::PointerGone);
        }
    }
    fn after_frame(&mut self) -> Next {
        self.done |= self.app.quit;
        if self.app.snapshots.due() {
            return Next::Picture;
        }
        if self.done || !self.automatic() {
            return Next::Frame;
        }
        self.frame += 1;
        let live = &self.app.live;
        let busy = if live.on { live.scanning() } else { self.app.busy() };
        self.idle = if busy { 0 } else { self.idle + 1 };
        // A stream is never idle: the waterfall must have some rows.
        let complete = if live.running() { live.rows_received >= 90 } else { self.idle > 10 };
        let complete = complete && !self.app.siggen.previewing();
        if !(self.frame > 20 && complete || self.frame > 3000) {
            return Next::Frame;
        }
        if !self.screenshot.is_empty() {
            return Next::Picture;
        }
        self.finish();
        Next::Frame
    }
    fn picture(&mut self, picture: Result<RgbImage, String>, areas: &Areas, scale: f32, now: f64) {
        if self.screenshot.is_empty() {
            match picture {
                Ok(p) => self.app.snapshots.save(&p, areas, scale, self.app.shown_path().as_ref(), now),
                Err(e) => log_error!("app", "snapshot: {e}"),
            }
            return;
        }
        match picture.and_then(|p| write_ppm(self.screenshot.as_ref(), &p)) {
            Ok(()) => log::status("main", format_args!("screenshot {} written", self.screenshot)),
            Err(e) => log_error!("main", "screenshot {} FAILED: {e}", self.screenshot),
        }
        self.finish();
    }
    fn finish(&mut self) {
        if !self.session_out.is_empty() {
            let saved = match self.app.live.on {
                true => Err("no file is open".into()),
                false => self.app.save_session(&self.session_out, false),
            };
            match saved {
                Ok(()) => log::status("main", format_args!("session {} written", self.session_out)),
                Err(e) => {
                    log_error!("main", "session not written: {e}");
                    self.ok = false;
                }
            }
        }
        self.done = true;
    }
}
type Areas = [Option<ui::Area>];

fn write_ppm(path: &BStr, p: &RgbImage) -> Result<(), String> {
    let mut bytes = format!("P6\n{} {}\n255\n", p.w, p.h).into_bytes();
    bytes.extend_from_slice(&p.px);
    std::fs::write(os::to_path(path), bytes).map_err(|e| os::error_text(&e))
}

fn headless(start: &Start) -> Result<bool, String> {
    let (size, scale) = ([start.size.0, start.size.1], start.scale);
    let mut o = offscreen::Offscreen::new(size, scale, !start.screenshot.is_empty())
        .map_err(|e| format!("no picture without a graphics driver ({e}); on Linux, Mesa has one in software"))?;
    log_info!("main", "window {}x{}, scale {scale:.2}, headless renderer ({})", size[0], size[1], o.renderer());
    let mut p = Program::new(start, &o.ctx, format!("headless, {}", o.renderer()));
    while !p.done {
        o.frame(Vec::new(), |ui| p.app.ui(ui));
        if p.after_frame() == Next::Picture {
            let areas = p.app.snapshots.areas;
            p.picture(o.picture(), &areas, scale, 0.0);
        } else if p.app.live.on || p.app.busy() {
            std::thread::sleep(Duration::from_millis(16));
        }
    }
    Ok(p.ok)
}

/// A program in a window of the desktop.
struct Desktop {
    p: Program,
    title: String,
    /// The picture that was asked for, and where the plots were.
    picture: Arc<Mutex<Option<Arc<ColorImage>>>>,
    areas: Option<Vec<Option<ui::Area>>>,
    ok: Arc<Mutex<bool>>,
}
#[cfg(target_os = "macos")]
impl Desktop {
    /// From Finder and the Dock.
    fn requests(&mut self) {
        for path in finder::take_files() {
            log_info!("main", "opening {path} (from Finder)");
            self.p.app.open(&path);
        }
        self.p.app.quit |= finder::take_quit();
    }
}
impl eframe::App for Desktop {
    fn raw_input_hook(&mut self, _: &Context, input: &mut egui::RawInput) {
        self.p.filter(&mut input.events);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let taken = self.picture.lock().ok().and_then(|mut p| p.take());
        if let Some((picture, areas)) = taken.and_then(|p| Some((p, self.areas.take()?))) {
            let now = ctx.input(|i| i.time);
            self.p.picture(Ok(ui::rgb(&picture)), &areas, ctx.pixels_per_point(), now);
        }
        #[cfg(target_os = "macos")]
        self.requests();
        self.p.app.ui(ui);
        // One picture at a time: the frame count waits for it.
        if self.areas.is_none() && self.p.after_frame() == Next::Picture {
            self.areas = Some(self.p.app.snapshots.areas.to_vec());
            let to = self.picture.clone();
            let repaint = ctx.clone();
            ctx.request_screenshot(move |image| {
                if let Ok(mut p) = to.lock() {
                    *p = Some(image);
                }
                repaint.request_repaint();
            });
        }
        let title = self.p.app.title();
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        if self.p.done {
            if let Ok(mut ok) = self.ok.lock() {
                *ok = self.p.ok;
            }
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else if self.p.active() || self.areas.is_some() {
            ctx.request_repaint();
        }
    }
}

#[cfg(not(target_os = "macos"))]
use eframe::run_native as run_window;
/// `run_native`, with the requests of Finder and the Dock.
#[cfg(target_os = "macos")]
fn run_window(title: &str, options: eframe::NativeOptions, create: eframe::AppCreator<'_>) -> eframe::Result {
    let events = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    if !finder::install() {
        log_error!("main", "no files from Finder: this version of winit is not known");
    }
    let mut app = eframe::create_native(title, options, create, &events);
    Ok(events.run_app(&mut app)?)
}

fn window(start: Start) -> Result<bool, String> {
    let ok = Arc::new(Mutex::new(true));
    let result = ok.clone();
    let title = "wvt - IQ waveform viewer";
    let size = [start.size.0 as f32, start.size.1 as f32];
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(size).with_app_id("wvt"),
        ..Default::default()
    };
    let create = move |cc: &eframe::CreationContext| -> Result<Box<dyn eframe::App>, _> {
        let gpu = cc.wgpu_render_state.as_ref().ok_or("no graphics driver")?;
        level_image::install(&mut gpu.renderer.write(), &gpu.device, gpu.target_format);
        let ctx = &cc.egui_ctx;
        #[cfg(target_os = "macos")]
        finder::wake(ctx);
        if start.scale != 1.0 {
            ctx.set_zoom_factor(start.scale / ctx.native_pixels_per_point().unwrap_or(1.0));
        }
        let info = gpu.adapter.get_info();
        log_info!(
            "main",
            "window {}x{}, scale {:.2}, {} renderer ({:?})",
            start.size.0,
            start.size.1,
            start.scale,
            info.name,
            info.backend
        );
        let p = Program::new(&start, ctx, format!("{:?}", info.backend));
        Ok(Box::new(Desktop { p, title: title.into(), picture: Arc::default(), areas: None, ok: result }))
    };
    run_window(title, options, Box::new(create)).map_err(|e| format!("no window: {e}"))?;
    let ok = ok.lock().map_or(true, |ok| *ok);
    Ok(ok)
}

/// With the graphics driver. Without one the tests say so and pass; WVT_NEED_GPU=1 makes that
/// a failure (rust/check.sh, and the Linux runner).
#[cfg(test)]
mod tests {
    use super::*;
    use wvt_io::format::SampleFormat;

    /// 0.1 s at 1 MS/s: a tone at +100 kHz in the first half.
    fn start(dir: &tempfile::TempDir) -> Start {
        let file = dir.path().join("tone.cf32");
        let samples = (0..100_000).flat_map(|k| {
            let phase = std::f64::consts::TAU * 0.1 * f64::from(k);
            let a = if k < 50_000 { 0.5 } else { 0.0005 };
            [(a * phase.cos()) as f32, (a * phase.sin()) as f32]
        });
        std::fs::write(&file, samples.flat_map(f32::to_le_bytes).collect::<Vec<u8>>()).unwrap();
        Start {
            defaults: Defaults {
                db_min: Some(-100.0),
                db_max: Some(0.0),
                snapshot_folder: os::from_path(&dir.path().join("plots")),
                ..Default::default()
            },
            scale: 1.5,
            size: (1500, 1650),
            headless: true,
            file: os::from_path(&file),
            overrides: Overrides {
                format: Some((SampleFormat::Cf32, false)),
                rate: Some(1e6),
                fc: Some(100e6),
                ..Default::default()
            },
            screenshot: os::from_path(&dir.path().join("all.ppm")),
            session_out: os::from_path(&dir.path().join("all.json")),
            ..Default::default()
        }
    }
    fn driver() -> bool {
        match offscreen::Offscreen::new([64, 64], 1.0, true) {
            Ok(_) => true,
            Err(e) if std::env::var_os("WVT_NEED_GPU").is_some() => panic!("no graphics driver: {e}"),
            Err(e) => {
                eprintln!("skipped: no graphics driver: {e}");
                false
            }
        }
    }

    #[test]
    fn screenshot_and_session() {
        let dir = tempfile::tempdir().unwrap();
        let s = start(&dir);
        if !driver() {
            return;
        }
        assert!(run(s.clone()));
        let picture = std::fs::read(os::to_path(&s.screenshot)).unwrap();
        let head = b"P6\n1500 1650\n255\n";
        assert!(picture.starts_with(head) && picture.len() == head.len() + 1500 * 1650 * 3);
        assert!(!run(s), "a session file is not replaced");
    }
    /// A session needs no graphics driver.
    #[test]
    fn session_only() {
        let dir = tempfile::tempdir().unwrap();
        let s = Start { screenshot: BString::default(), ..start(&dir) };
        assert!(run(s.clone()));
        assert!(std::fs::read_to_string(os::to_path(&s.session_out)).unwrap().contains("\"wvt_session\": 1"));
        let s = Start { file: "no such file".into(), session_out: "x.json".into(), ..s };
        assert!(!run(s), "no recording, no session");
    }

    /// The colors of the waterfall are those of its levels, and a snapshot has the plot alone.
    #[test]
    fn colors_and_snapshots() {
        if !driver() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let s = start(&dir);
        let mut o = offscreen::Offscreen::new([1500, 1650], 1.5, true).unwrap();
        let mut p = Program::new(&s, &o.ctx, String::new());
        let mut next = Next::Frame;
        while next == Next::Frame {
            o.frame(vec![Event::PointerMoved(egui::pos2(200.0, 500.0))], |ui| p.app.ui(ui));
            next = p.after_frame();
            std::thread::sleep(Duration::from_millis(1));
        }
        let areas = &p.app.snapshots;
        let inside = areas.insides[wvt_io::snapshot::SnapPlot::Waterfall as usize];
        let (picture, v) = (o.picture().unwrap(), &p.app.viewer);
        let map = colormap::ALL[v.colormap].table();
        for (x, y) in [(0.6, 0.23), (0.6, 0.77), (0.33, 0.27), (0.87, 0.73)] {
            let at = inside.min + inside.size() * egui::vec2(x, y);
            let (px, py) = ((at.x * 1.5) as usize, (at.y * 1.5) as usize);
            let got = &picture.px[(py * picture.w + px) * 3..][..3];
            let level =
                v.level_at(v.time.min + f64::from(y) * v.time.span(), v.freq.min + f64::from(x) * v.freq.span());
            let want = map[(level.unwrap() + 100.0).mul_add(2.55, 0.0).clamp(0.0, 255.0) as usize];
            let far = got.iter().zip(want.to_array()).map(|(a, b)| a.abs_diff(b)).max().unwrap();
            assert!(far <= 12, "at {x} {y}: {got:?}, not {want:?} ({level:?} dB)");
        }

        // The export hides the pointer and its crosshair.
        p.app.snapshots.export();
        let mut frames = 0;
        loop {
            let mut events = vec![Event::PointerMoved(egui::pos2(200.0, 500.0))];
            p.filter(&mut events);
            o.frame(events, |ui| p.app.ui(ui));
            frames += 1;
            if p.app.snapshots.due() {
                break;
            }
        }
        assert_eq!(frames, 3);
        let areas = p.app.snapshots.areas;
        p.app.snapshots.save(&o.picture().unwrap(), &areas, 1.5, p.app.viewer.path(), 1.0);
        let message = p.app.snapshots.message(2.0).unwrap();
        assert!(message.starts_with("Saved 7 plots (overview, spectrum, waterfall, iq, am, fm, pm)"), "{message}");
        assert!(dir.path().join("plots/tone_capture_waterfall_1.png").exists());
        assert!(!dir.path().join("plots/tone_capture_analysis_1.png").exists());
    }
}
