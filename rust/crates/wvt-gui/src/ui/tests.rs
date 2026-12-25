//! The whole window with events in place of a mouse and a keyboard. It is laid out, not drawn.
mod analysis;
mod generator;
mod gpu;
mod suppress;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bstr::ByteSlice;
use egui::{pos2, vec2, Context, Event, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, Shape};
use wvt_common::num::fmt_si;
use wvt_common::os;
use wvt_io::format::SampleFormat;
use wvt_io::marker::MeasPlot;
use wvt_io::recorder::{OutputName, RecordConfig};
use wvt_io::snapshot::SnapPlot;
use wvt_live::device::StreamConfig;
use wvt_siggen::bus::bus;

use super::{App, LiveDefaults};
use crate::axis::View;
use crate::viewer::{Defaults, Overrides, Viewer};

const FS: f64 = 1e6;
const FC: f64 = 100e6;
/// The recording: 0.2 s of a tone, on in the first half of each 10 ms.
const TONE: f64 = 100e3;

struct Bench {
    ctx: Context,
    app: App,
    time: f64,
    /// The texts of the last frame, and where they are.
    texts: Vec<(String, Rect)>,
    /// The last text that was copied.
    copied: String,
    dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Bench {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tone.cf32");
        let samples = (0..200_000).flat_map(|k| {
            let on = k / 5000 % 2 == 0;
            let phase = std::f64::consts::TAU * TONE / FS * f64::from(k);
            let a = if on { 0.5 } else { 0.001 };
            [(a * phase.cos()) as f32, (a * phase.sin()) as f32]
        });
        std::fs::write(&file, samples.flat_map(f32::to_le_bytes).collect::<Vec<u8>>()).unwrap();
        let ctx = Context::default();
        super::style(&ctx);
        let mut app = App::new(
            Viewer::new(Defaults::default(), Arc::new(|| ())),
            &LiveDefaults::default(),
            &Default::default(),
            false,
        );
        let o = Overrides {
            format: Some((SampleFormat::ALL[0], false)),
            rate: Some(FS),
            fc: Some(FC),
            ..Default::default()
        };
        assert!(app.viewer.open(&os::from_path(&file), &o), "{}", app.viewer.status);
        let mut b = Bench { ctx, app, time: 0.0, texts: Vec::new(), copied: String::new(), dir };
        b.settle();
        b
    }
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 950.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let ctx = self.ctx.clone();
        let mut out = ctx.run_ui(input, |ui| self.app.ui(ui));
        out.textures_delta.clear();
        for c in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(t) = c {
                self.copied.clone_from(t);
            }
        }
        self.texts.clear();
        for s in &out.shapes {
            find_texts(&s.shape, &mut self.texts);
        }
    }
    /// Until the workers are done and the plots have their results.
    fn settle(&mut self) {
        let start = Instant::now();
        let mut quiet = 0;
        while quiet < 3 {
            self.frame(vec![]);
            let v = &self.app.viewer;
            let complete = v.waterfall.is_some() && v.demodulated.is_some() && v.overview.is_some();
            quiet = if complete && !v.busy() { quiet + 1 } else { 0 };
            assert!(start.elapsed() < Duration::from_secs(60), "the plots don't get complete");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn text(&self, wanted: &str) -> Pos2 {
        let all = || self.texts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>();
        // The last one: lists and windows are over the rest.
        let found = self.texts.iter().rev().find(|t| t.0.trim() == wanted);
        found.unwrap_or_else(|| panic!("no text '{wanted}' in {:?}", all())).1.center()
    }
    fn shows(&self, part: &str) -> bool {
        self.texts.iter().any(|t| t.0.contains(part))
    }

    fn point(&mut self, at: Pos2) {
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![]);
    }
    fn button(&mut self, at: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) {
        self.frame(vec![
            Event::ModifiersChanged(modifiers),
            Event::PointerMoved(at),
            Event::PointerButton { pos: at, button, pressed, modifiers },
        ]);
    }
    fn click_with(&mut self, at: Pos2, button: PointerButton, modifiers: Modifiers) {
        self.point(at);
        self.button(at, button, true, modifiers);
        self.button(at, button, false, modifiers);
        self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    }
    fn click(&mut self, text: &str) {
        // So long after the one before that it is no double click.
        self.time += 1.0;
        self.click_with(self.text(text), PointerButton::Primary, Modifiers::NONE);
    }
    /// Chooses in the list at the right of the menu bar.
    fn source(&mut self, name: &str) {
        self.click_with(self.text("Source") + vec2(50.0, 0.0), PointerButton::Primary, Modifiers::NONE);
        self.click(name);
    }
    /// A new value in a field, which shows `now`.
    fn type_into(&mut self, now: &str, value: &str) {
        self.click(now);
        self.frame(vec![Event::Text(value.into())]); // in place of the old text, which is selected
        self.press(Key::Enter);
    }
    /// Opens a menu of the menu bar, which is above everything else.
    fn menu(&mut self, name: &str) {
        let at = self.texts.iter().find(|t| t.0 == name).unwrap().1.center();
        self.click_with(at, PointerButton::Primary, Modifiers::NONE);
    }
    fn drag(&mut self, button: PointerButton, from: Pos2, to: Pos2) {
        self.point(from);
        self.button(from, button, true, Modifiers::NONE);
        for k in 1..=5 {
            self.frame(vec![Event::PointerMoved(from + (to - from) * (k as f32 / 5.0))]);
        }
        self.button(to, button, false, Modifiers::NONE);
        self.frame(vec![]);
    }
    fn wheel(&mut self, at: Pos2, lines: f32) {
        self.point(at);
        self.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }]);
        for _ in 0..30 {
            self.frame(vec![]); // egui spreads a notch over some frames
        }
    }
    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            let key = Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
            self.frame(vec![Event::ModifiersChanged(modifiers), key]);
        }
        self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    }
    fn press(&mut self, key: Key) {
        self.key(key, Modifiers::NONE);
    }

    /// The plot inside its axes.
    fn inside(&self, p: SnapPlot) -> Rect {
        self.app.snapshots.insides[p as usize]
    }
    /// A place in a plot: 0 to 1 of its axes.
    fn at(&self, p: SnapPlot, x: f32, y: f32) -> Pos2 {
        let r = self.inside(p);
        r.min + r.size() * vec2(x, y)
    }
    fn time_at(&mut self, at: Pos2) -> f64 {
        self.point(at);
        self.app.hover.time.unwrap()
    }
    fn freq_at(&mut self, at: Pos2) -> f64 {
        self.point(at);
        self.app.hover.freq.unwrap()
    }
}
fn find_texts(s: &Shape, to: &mut Vec<(String, Rect)>) {
    match s {
        Shape::Vec(all) => all.iter().for_each(|s| find_texts(s, to)),
        Shape::Text(t) => to.push((t.galley.text().to_owned(), t.galley.rect.translate(t.pos.to_vec2()))),
        _ => {}
    }
}
fn near(a: f64, b: f64, tolerance: f64) -> bool {
    (a - b).abs() <= tolerance
}

#[test]
fn a_recording() {
    let mut b = Bench::new();
    let v = &b.app.viewer;
    assert_eq!(v.title(), "wvt - tone.cf32");
    assert_eq!((v.time, v.freq), (View::new(0.0, 0.2), View::new(99.5e6, 100.5e6)));
    let (on, off) = (v.level_at(0.0025, FC + TONE).unwrap(), v.level_at(0.0075, FC + TONE).unwrap());
    assert!(near(f64::from(on - off), 54.0, 2.0), "{on} dB and {off} dB");
    for text in ["1 MSps", "100 MHz", "200 kS | 200 ms | 1.6 MB", "I / Q", "FM"] {
        assert!(b.shows(text), "{text}");
    }
    // The status bar has the values at the pointer.
    let at = b.at(SnapPlot::Waterfall, 0.6, 0.0125);
    b.point(at);
    b.frame(vec![]);
    assert!(b.shows("dB  AM=0.5  FM=") && b.shows("t=2.") && b.shows("f=100.1"), "{:?}", b.texts.last());
}

#[test]
fn pan_and_zoom() {
    let mut b = Bench::new();
    // The wheel zooms at the pointer, and the linked plots follow.
    let at = b.at(SnapPlot::Waterfall, 0.3, 0.4);
    let (t, f) = (b.time_at(at), b.freq_at(at));
    b.wheel(at, 5.0);
    let v = &b.app.viewer;
    assert!(v.time.span() < 0.15 && v.freq.span() < 0.75e6, "{:?} {:?}", v.time, v.freq);
    assert!(near(b.time_at(at), t, 1e-6) && near(b.freq_at(at), f, 1.0));
    let same_f = b.at(SnapPlot::Spectrum, 0.3, 0.5);
    assert!(near(b.freq_at(same_f), f, 1.0), "the spectrum has the same axis");

    // A drag keeps the point under the pointer.
    let to = at + vec2(60.0, -50.0);
    b.drag(PointerButton::Primary, at, to);
    assert!(near(b.time_at(to), t, 1e-6) && near(b.freq_at(to), f, 1.0));

    // On the x axis, only x.
    let (time, freq) = (b.app.viewer.time, b.app.viewer.freq);
    let below = b.at(SnapPlot::Waterfall, 0.5, 1.0) + vec2(0.0, 12.0);
    b.wheel(below, 3.0);
    assert!(b.app.viewer.time == time && b.app.viewer.freq.span() < freq.span());

    // A box with the right button.
    let (p, q) = (b.at(SnapPlot::Waterfall, 0.2, 0.3), b.at(SnapPlot::Waterfall, 0.6, 0.5));
    let want = (b.time_at(p), b.time_at(q), b.freq_at(p), b.freq_at(q));
    b.drag(PointerButton::Secondary, p, q);
    let (time, freq) = (b.app.viewer.time, b.app.viewer.freq);
    assert!(near(time.min, want.0, 1e-5) && near(time.max, want.1, 1e-5), "{time:?} {want:?}");
    assert!(near(freq.min, want.2, 100.0) && near(freq.max, want.3, 100.0), "{freq:?} {want:?}");

    b.press(Key::A);
    assert_eq!((b.app.viewer.time, b.app.viewer.freq), (View::new(0.0, 0.2), View::new(99.5e6, 100.5e6)));
    // Not over the end of the file.
    let (from, to) = (b.at(SnapPlot::Fm, 0.1, 0.5), b.at(SnapPlot::Fm, 0.9, 0.5));
    b.drag(PointerButton::Primary, from, to);
    assert!(b.app.viewer.time.min >= -0.0041, "{:?}", b.app.viewer.time);
}

#[test]
fn double_click_fits() {
    let mut b = Bench::new();
    let at = b.at(SnapPlot::Spectrum, 0.5, 0.5);
    b.wheel(at, 6.0);
    b.settle();
    assert!(b.app.viewer.freq.span() < 0.7e6);
    for _ in 0..2 {
        b.button(at, PointerButton::Primary, true, Modifiers::NONE);
        b.button(at, PointerButton::Primary, false, Modifiers::NONE);
    }
    b.frame(vec![]);
    assert_eq!(b.app.viewer.freq, View::new(99.5e6, 100.5e6));
}

#[test]
fn channel() {
    let mut b = Bench::new();
    let at = b.at(SnapPlot::Waterfall, 0.7, 0.5);
    let f = b.freq_at(at);
    b.click_with(at, PointerButton::Primary, Modifiers::COMMAND | Modifiers::CTRL);
    assert!(b.app.viewer.demod.chan_on && near(b.app.viewer.demod.chan.offset, f - FC, 1.0));
    // The line at the center moves it; the edge changes the width, on both sides.
    let to = at + vec2(-100.0, 0.0);
    let want = b.freq_at(to);
    b.drag(PointerButton::Primary, at, to);
    let c = b.app.viewer.demod.chan;
    assert!(near(c.offset, want - FC, 2500.0) && c.bw == 50e3, "{c:?} {}", want - FC);
    let hz = b.app.viewer.freq.span() / f64::from(b.inside(SnapPlot::Waterfall).width());
    let edge = to + vec2((25e3 / hz) as f32, 0.0);
    b.drag(PointerButton::Primary, edge, edge + vec2(30.0, 0.0));
    let wide = b.app.viewer.demod.chan;
    assert!(wide.offset == c.offset && near(wide.bw, 50e3 + 60.0 * hz, 3.0 * hz), "{wide:?}");
    assert_eq!(b.app.viewer.freq, View::new(99.5e6, 100.5e6), "the plot did not move");
    // To the strongest signal.
    b.click("To peak");
    assert!(near(b.app.viewer.demod.chan.offset, TONE, 2000.0), "{:?}", b.app.viewer.demod.chan);
    b.settle();
    assert!(b.shows("| D="));
    b.press(Key::C);
    assert!(!b.app.viewer.demod.chan_on);
}

#[test]
fn keys() {
    let mut b = Bench::new();
    b.press(Key::Plus);
    let v = b.app.viewer.time;
    assert!(near(v.min, 0.05, 1e-12) && near(v.max, 0.15, 1e-12), "{v:?}");
    b.press(Key::ArrowRight);
    assert!(near(b.app.viewer.time.min, 0.06, 1e-12));
    b.press(Key::Home);
    assert_eq!(b.app.viewer.time.min, 0.0);
    b.press(Key::PageDown);
    assert!(near(b.app.viewer.time.min, 0.1, 1e-12));
    b.press(Key::B);
    assert_eq!(b.app.viewer.bookmarks[0].name, "B1 @ 100 ms");
    b.press(Key::Z);
    assert!(near(b.app.viewer.time.min, 0.1, 1e-12), "Z needs the markers");
    b.press(Key::T);
    b.press(Key::Z);
    let v = b.app.viewer.time;
    assert!(near(v.min, 0.05, 1e-12) && near(v.max, 0.15, 1e-12), "{v:?}");
    b.press(Key::F);
    assert!(b.shows("F1") && b.shows("T2") && b.shows("dF=250 kHz"));
    // Not while something is typed.
    let path = b.app.viewer.path().to_str_lossy().into_owned();
    b.click(&path);
    b.press(Key::T);
    assert!(b.app.viewer.show_time_markers);
    b.press(Key::Escape);
    b.press(Key::T);
    assert!(!b.app.viewer.show_time_markers);
    b.key(Key::Q, Modifiers::COMMAND | Modifiers::CTRL);
    assert!(b.app.quit);
}

#[test]
fn markers() {
    let mut b = Bench::new();
    b.press(Key::T);
    // T1 is at a quarter of the time axis.
    let at = |b: &Bench, x: f32| b.at(SnapPlot::Am, x, 0.5);
    let (from, to) = (at(&b, 0.25), at(&b, 0.4));
    b.drag(PointerButton::Primary, from, to);
    assert!(near(b.app.viewer.time_markers[0], 0.08, 2e-4), "{:?}", b.app.viewer.time_markers);
    assert_eq!(b.app.viewer.time, View::new(0.0, 0.2));

    // P1 on the peak of the spectrum, P2 at the pointer, on the trace.
    b.key(Key::P, Modifiers::SHIFT);
    let p1 = b.app.viewer.points.at[0];
    assert!(p1.plot == Some(MeasPlot::Spectrum) && near(p1.f, FC + TONE, 1000.0), "{p1:?}");
    let place = at(&b, 0.76);
    b.point(place);
    b.press(Key::M);
    let p2 = b.app.viewer.points.at[1];
    assert!(p2.plot == Some(MeasPlot::Am) && near(p2.t, 0.152, 2e-3), "{p2:?}");
    let level = b.app.viewer.point_value(1).unwrap();
    assert!(near(level, 0.5, 0.01), "{level}");
    b.frame(vec![Event::PointerGone]);
    assert!(b.shows("P1-P2 (no shared axis)"));
    b.key(Key::M, Modifiers::SHIFT);
    assert!(!b.app.viewer.points.any());

    // Alt+click on the waterfall puts one where it is, and a drag moves it.
    let at = b.at(SnapPlot::Waterfall, 0.3, 0.3);
    let (t, f) = (b.time_at(at), b.freq_at(at));
    b.click_with(at, PointerButton::Primary, Modifiers::ALT);
    let p = b.app.viewer.points.at[0];
    assert!(p.plot == Some(MeasPlot::Waterfall) && near(p.t, t, 1e-9) && near(p.f, f, 1e-3), "{p:?}");
    let to = b.at(SnapPlot::Waterfall, 0.5, 0.6);
    b.drag(PointerButton::Primary, at, to);
    let p = b.app.viewer.points.at[0];
    assert!(near(p.t, b.time_at(to), 1e-6) && near(p.f, b.freq_at(to), 1.0), "{p:?}");
}

#[test]
fn fields() {
    let mut b = Bench::new();
    let type_in = |b: &mut Bench, field: &str, text: &str, end: Key| {
        b.click(field);
        b.frame(vec![Event::Text(text.into())]); // in place of the old text, which is selected
        b.press(end);
    };
    type_in(&mut b, "1 MSps", "2M", Key::Enter);
    let v = &b.app.viewer;
    assert_eq!((v.fs, v.time, v.freq), (2e6, View::new(0.0, 0.1), View::new(99e6, 101e6)), "the same samples");
    type_in(&mut b, "2 MSps", "5M", Key::Escape);
    assert_eq!(b.app.viewer.fs, 2e6);
    type_in(&mut b, "2 MSps", "rubbish", Key::Enter);
    assert_eq!(b.app.viewer.fs, 2e6);
    type_in(&mut b, "100 MHz", "433.92M", Key::Enter);
    assert_eq!((b.app.viewer.fc, b.app.viewer.freq), (433.92e6, View::new(432.92e6, 434.92e6)));
    type_in(&mut b, "start", "20m", Key::Enter);
    assert_eq!(b.app.viewer.extent(), View::new(0.02, 0.1));
    b.settle();
    assert!(b.shows("segment 80 ms"));
    // An empty field takes the limit away.
    let at =
        b.texts.iter().filter(|t| t.0 == "20 ms").map(|t| t.1.center()).min_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    b.click_with(at, PointerButton::Primary, Modifiers::NONE);
    b.press(Key::Backspace);
    b.press(Key::Enter);
    assert_eq!(b.app.viewer.extent(), View::new(0.0, 0.1));
}

#[test]
fn menus_and_options() {
    let mut b = Bench::new();
    b.menu("View");
    b.click("Time markers");
    assert!(b.app.viewer.show_time_markers);
    // The menu of a time plot, with the right button.
    let at = b.at(SnapPlot::Am, 0.5, 0.5);
    b.click_with(at, PointerButton::Secondary, Modifiers::NONE);
    b.frame(vec![]);
    assert!(b.shows("Auto Y"), "{:?}", b.texts);
    b.click("Linear");
    b.click("dB");
    b.settle();
    assert!(b.shows("envelope (dB)"), "{:?} {:?}", b.app.viewer.demod.am_mode, b.texts);
    assert!(b.shows("Auto Y"), "the options stay open");
    b.frame(vec![Event::PointerGone]);
    b.click("Go to / bookmarks");
    assert!(!b.shows("Auto Y"), "a click beside them closes the options");
    b.click("Add bookmark (B)");
    assert_eq!(b.app.viewer.bookmarks.len(), 1);
    // Fields in a list don't close it.
    b.click("cf32");
    b.click("Swap I/Q");
    b.click("Big endian");
    assert!(b.app.viewer.fp.swap_iq && b.app.viewer.fp.big_endian);
    b.click("ci16 (complex int16)");
    b.frame(vec![]);
    assert!(b.app.viewer.fp.fmt.name().contains("16") && !b.shows("Swap I/Q"));
    b.menu("Help");
    b.click("Keyboard and mouse");
    b.frame(vec![]);
    assert!(b.shows("Zoom to the time markers"));
}

#[test]
fn strips() {
    let mut b = Bench::new();
    b.app.viewer.set_view(0.0, 0.02);
    b.frame(vec![]);
    let strip = b.app.snapshots.areas[SnapPlot::Overview as usize].unwrap().shown();
    let at = |x: f32| pos2(strip.left() + x * strip.width(), strip.center().y);
    b.click_with(at(0.5), PointerButton::Primary, Modifiers::NONE);
    assert!(near(b.app.viewer.time.mid(), 0.1, 1e-6), "a click jumps: {:?}", b.app.viewer.time);
    b.drag(PointerButton::Primary, at(0.5), at(0.6));
    assert!(near(b.app.viewer.time.mid(), 0.12, 1e-4), "the box moves: {:?}", b.app.viewer.time);
    b.drag(PointerButton::Primary, at(0.65), at(0.8));
    let v = b.app.viewer.time;
    assert!(near(v.min, 0.11, 1e-4) && near(v.max, 0.16, 1e-4), "the edge moves alone: {v:?}");
    // The scroll bar under it: beside the thumb, one view back.
    let bar = pos2(strip.left() + 5.0, strip.bottom() + 12.0);
    b.click_with(bar, PointerButton::Primary, Modifiers::NONE);
    assert!(near(b.app.viewer.time.min, 0.06, 1e-4), "{:?}", b.app.viewer.time);
}

#[test]
fn session() {
    let mut b = Bench::new();
    b.menu("File");
    b.click("Save file session...");
    b.frame(vec![]);
    b.click("Save");
    let path = b.dir.path().join("tone.wvtsession.json");
    let path = os::from_path(&path);
    assert_eq!(b.app.viewer.status, format!("Saved {path}"));
    b.click("Save");
    assert!(b.shows("tick \"Replace an existing file\""));
    b.app.viewer.set_view(0.05, 0.06);
    b.app.viewer.demod.chan_on = true;
    assert!(b.app.viewer.open(&path, &Overrides::default()));
    assert_eq!((b.app.viewer.time, b.app.viewer.demod.chan_on), (View::new(0.0, 0.2), false));
}

/// A box on the waterfall with the crosshair, its handles, and the files that it gives.
#[test]
fn export_of_a_region() {
    // It writes the same file twice: both on the GPU, or both on the CPU.
    let _still = gpu::SWITCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut b = Bench::new();
    let view = (b.app.viewer.time, b.app.viewer.freq);
    // A marker in the way does not move.
    b.press(Key::T);
    let markers = b.app.viewer.time_markers;
    b.click_with(b.at(SnapPlot::Waterfall, 0.5, 0.5), PointerButton::Secondary, Modifiers::NONE);
    b.click("Select a region to export...");
    assert!(b.app.export.selecting);
    b.frame(vec![]);
    assert!(b.shows("Drag a box on the waterfall to export it"));
    b.press(Key::Escape);
    assert!(!b.app.export.selecting && !b.app.export.open);

    b.click_with(b.at(SnapPlot::Waterfall, 0.5, 0.5), PointerButton::Secondary, Modifiers::NONE);
    b.click("Select a region to export...");
    let (p, q) = (b.at(SnapPlot::Waterfall, 0.55, 0.25), b.at(SnapPlot::Waterfall, 0.65, 0.75));
    let want = (b.time_at(p), b.time_at(q), b.freq_at(p), b.freq_at(q));
    b.drag(PointerButton::Primary, p, q);
    let e = &b.app.export;
    assert!(e.open && !e.selecting && !e.full_band);
    let is = |e: &super::Export, t: [f64; 2], f: [f64; 2]| {
        near(e.time[0], t[0], 1e-6)
            && near(e.time[1], t[1], 1e-6)
            && near(e.band[0], f[0], 1.0)
            && near(e.band[1], f[1], 1.0)
    };
    assert!(is(e, [want.0, want.1], [want.2, want.3]), "{:?} {:?} {want:?}", e.time, e.band);
    assert_eq!((b.app.viewer.time, b.app.viewer.freq, b.app.viewer.time_markers), (view.0, view.1, markers));
    b.press(Key::T);

    // An edge, then the whole box; the rest of the plot still pans.
    let right = pos2(q.x, (p.y + q.y) / 2.0 + 30.0);
    b.drag(PointerButton::Primary, right, right + vec2(20.0, 0.0));
    let per = b.app.viewer.freq.span() / f64::from(b.inside(SnapPlot::Waterfall).width());
    let high = want.3 + 20.0 * per;
    assert!(is(&b.app.export, [want.0, want.1], [want.2, high]), "{:?}", b.app.export.band);
    let center = pos2((p.x + q.x) / 2.0 + 10.0, (p.y + q.y) / 2.0);
    b.drag(PointerButton::Primary, center, center - vec2(20.0, 0.0));
    let e = &b.app.export;
    assert!(is(e, [want.0, want.1], [want.2 - 20.0 * per, want.3]), "{:?} {want:?}", e.band);
    assert_eq!(b.app.viewer.freq, view.1);

    // What it writes is what the window said.
    b.app.export.time = [0.05, 0.15];
    b.app.export.band = [FC + TONE - 10e3, FC + TONE + 10e3];
    b.frame(vec![]);
    b.frame(vec![]);
    assert!(b.shows("25 kS/s at 100.1 MHz, cf32"), "{:?}", b.texts);
    let write = |b: &mut Bench, button: &str| {
        b.click(button);
        let start = Instant::now();
        while b.app.export.busy() {
            assert!(start.elapsed() < Duration::from_secs(30));
            b.frame(vec![]);
        }
        b.app.export.message.clone().unwrap()
    };
    let (text, problem) = write(&mut b, "Export");
    assert!(text.starts_with("Wrote tone_0.05s_100.1MHz_25kSps.sigmf-data") && !problem, "{text}");
    let file = b.dir.path().join("tone_0.05s_100.1MHz_25kSps.sigmf-data");
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(bytes.len(), 2500 * 8);
    assert_eq!(b.app.viewer.status, text);

    // The same again asks first.
    b.frame(vec![]);
    b.frame(vec![]);
    assert!(b.shows("This file exists"));
    b.click("Export");
    b.frame(vec![]);
    assert!(b.shows("Replace it?") && !b.app.export.busy());
    // The one of the question, not the one of the window.
    b.click("Cancel");
    b.frame(vec![]);
    assert!(!b.shows("Replace it?"));
    b.click("Export");
    b.frame(vec![]);
    let (text, _) = write(&mut b, "Replace");
    assert!(text.starts_with("Wrote ") && std::fs::read(&file).unwrap() == bytes, "{text}");

    // A new file: the region starts again.
    b.key(Key::E, Modifiers::COMMAND);
    assert!(!b.app.export.open);
    assert!(b.app.viewer.open(&os::from_path(&file), &Overrides::default()));
    b.settle();
    b.key(Key::E, Modifiers::COMMAND);
    b.frame(vec![]);
    let e = &b.app.export;
    assert!(e.open && e.full_band && e.time == [0.0, 0.1], "{:?}", e.time);
}

/// Without a sound card: the demodulator runs as fast as it can.
#[test]
fn audio() {
    use wvt_audio::demod::{AudioMode, Deemphasis};
    let mut b = Bench::new();
    let until = |b: &mut Bench, what: &str, done: &dyn Fn(&App) -> bool| {
        let start = Instant::now();
        while !done(&b.app) {
            let a = &b.app.audio;
            assert!(start.elapsed() < Duration::from_secs(20), "{what}: {:?} {:?} {}", a.playhead, a.stats, a.error);
            b.frame(vec![]);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    b.key(Key::D, Modifiers::COMMAND);
    b.frame(vec![]);
    assert!(b.app.audio.open && b.shows("Demodulator") && !b.app.viewer.demod.chan_on);
    b.click("Play");
    until(&mut b, "the end", &|a| a.audio.stats.as_ref().is_some_and(|s| s.finished));
    b.frame(vec![]);
    assert!(b.shows("End of range") && b.app.audio.playhead.is_some_and(|t| near(t, 0.2, 1e-9)));
    // It used the channel of the viewer, and turned that on.
    let chan = b.app.viewer.demod.chan;
    assert!(b.app.viewer.demod.chan_on && chan.bw == 12.5e3 && b.app.audio.params.bw == 12.5e3);
    let App { audio, viewer, .. } = &mut b.app;
    audio.set_mode(AudioMode::Wfm, viewer);
    assert_eq!((viewer.demod.chan.bw, audio.params.deemphasis), (200e3, Deemphasis::Us75));
    b.click("Stop");
    b.frame(vec![]);
    assert!(!b.app.audio.running() && b.app.audio.playhead.is_none());

    // Shift+click plays from there; the playhead can be dragged, also in a pause.
    b.app.audio.looped = true;
    b.click_with(b.at(SnapPlot::Pm, 0.25, 0.5), PointerButton::Primary, Modifiers::SHIFT);
    assert!(b.app.audio.running());
    b.app.audio.pause(true);
    b.app.audio.seek(10_000);
    until(&mut b, "a pause", &|a| a.audio.playhead == Some(0.01));
    b.app.audio.open = false; // it can be over the plots
    let view = b.app.viewer.time;
    let (from, to) = (b.at(SnapPlot::Iq, 0.05, 0.5), b.at(SnapPlot::Iq, 0.8, 0.5));
    b.drag(PointerButton::Primary, from, to);
    until(&mut b, "the drag", &|a| a.audio.playhead.is_some_and(|t| near(t, 0.16, 0.001)));
    assert_eq!(b.app.viewer.time, view, "the plot did not move");

    // It has its own channel, with a line to drag.
    b.app.audio.follow = false;
    b.app.audio.open = true;
    b.app.audio.params.offset = -200e3;
    b.frame(vec![]);
    let (from, to) = (b.at(SnapPlot::Spectrum, 0.3, 0.5), b.at(SnapPlot::Spectrum, 0.4, 0.5));
    b.drag(PointerButton::Primary, from, to);
    let got = b.app.audio.params.offset;
    assert!(near(got, -100e3, 2e3) && b.app.viewer.demod.chan.offset == 0.0, "{got}");

    // Another file or format stops it.
    b.app.viewer.set_rate(100e3);
    b.frame(vec![]);
    b.frame(vec![]);
    assert!(!b.app.audio.running() && b.shows("Audio stopped (source changed)"));

    // The view goes on with the playhead.
    b.app.viewer.set_view(0.0, 0.5);
    let App { audio, viewer, .. } = &mut b.app;
    audio.play(viewer, None);
    audio.pause(true);
    until(&mut b, "a pause", &|a| a.audio.stats.as_ref().is_some_and(|s| s.paused));
    for (t, start) in [(0.45, 0.0), (0.6, 0.575)] {
        b.app.audio.seek((t * 100e3) as i64);
        until(&mut b, "the seek", &|a| a.audio.playhead.is_some_and(|p| near(p, t, 1e-6)));
        let got = b.app.viewer.time;
        assert!(near(got.min, start, 1e-6) && near(got.span(), 0.5, 1e-9), "{got:?}");
    }
    b.app.audio.stop("");

    // The marked part as a WAV file.
    b.app.viewer.time_markers = [1.5, 0.5];
    b.app.audio.range = super::audio::Range::Markers;
    b.app.audio.prefix = b.dir.path().join("clip").to_string_lossy().into_owned();
    b.frame(vec![]);
    assert!(b.shows("Time markers, 1 s"));
    b.click("Save WAV");
    until(&mut b, "the WAV file", &|a| a.audio.message.starts_with("Wrote clip_"));
    let wav = std::fs::read(os::to_path(&b.app.audio.written.path)).unwrap();
    assert!(wav.starts_with(b"RIFF") && wav.len().abs_diff(44 + 2 * 48000) < 200, "{}", wav.len());
}

/// A narrow window, and one with nothing to show.
#[test]
fn sizes() {
    let mut b = Bench::new();
    for size in [vec2(300.0, 200.0), vec2(20.0, 20.0), vec2(5000.0, 3000.0)] {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
        let ctx = b.ctx.clone();
        for _ in 0..2 {
            ctx.run_ui(input.clone(), |ui| b.app.ui(ui)).textures_delta.clear();
        }
    }
    b.app.viewer.show = [false; 4];
    b.app.viewer.file = None;
    b.frame(vec![]);
    assert!(b.shows("No recording open"));
}

/// A live stream from the simulator: the source, the plots, the controls and the way back.
#[test]
fn live() {
    let mut b = Bench::new();
    b.app.live.cfg.rate = 1e6;
    let file_view = (b.app.viewer.freq, b.app.viewer.fs, b.app.viewer.db);
    b.source("Device");
    assert!(b.app.live.on && !b.app.live.running());
    let start = Instant::now();
    while b.app.live.scanning() {
        b.frame(vec![]);
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(2));
    }
    let sim = b.app.live.devices.iter().find(|d| d.driver == "sim").unwrap().clone();
    b.app.live.select(&sim);
    b.frame(vec![]);
    assert!(b.shows("not streaming") && !b.shows("Segment"));
    b.click("Start");
    let rows = |b: &mut Bench, more: usize| {
        let (start, from) = (Instant::now(), b.app.live.rows_received);
        while b.app.live.rows_received < from + more {
            b.frame(vec![]);
            assert!(start.elapsed() < Duration::from_secs(30), "{}", b.app.live.error);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    rows(&mut b, 20);
    assert!(b.shows("Streaming from wvt simulator") && b.shows("wvt simulator | "));
    let v = &b.app.viewer;
    assert_eq!((v.fs, v.fc, v.freq), (1e6, 100e6, View::new(99.5e6, 100.5e6)));
    let h = b.app.live.history.as_ref().unwrap();
    assert!(h.cols == 2048 && h.filled >= 20);
    // The tone of the simulator
    let peak = (0..h.cols).max_by(|a, c| h.avg_db[*a].total_cmp(&h.avg_db[*c])).unwrap();
    let tone = h.freqs[peak];
    assert!(v.db.0 < -70.0 && v.db.1 > v.db.0 + 20.0, "{:?}", v.db);

    // The crosshair, the level under it, and the channel
    let plot = b.app.snapshots.insides[SnapPlot::Waterfall as usize];
    let at = pos2(plot.left() + ((tone - 99.5e6) / 1e6) as f32 * plot.width(), plot.top() + 3.0);
    b.point(at);
    b.frame(vec![]);
    assert!(b.shows(" ago  ") && b.shows(" dB"), "{:?}", b.texts.last());
    b.click_with(at, PointerButton::Primary, Modifiers::COMMAND);
    assert!(b.app.viewer.demod.chan_on && (b.app.viewer.demod.chan.offset - (tone - 100e6)).abs() < 2e3);

    // Settings while it streams: other columns empty the history, a density comes.
    let gen = h_gen(&b);
    b.app.live.params.nfft = 512;
    b.app.live.params.density = true;
    b.frame(vec![]);
    rows(&mut b, 5);
    assert!(h_gen(&b) > gen && b.app.live.history.as_ref().unwrap().cols == 512);
    assert!(b.app.live.density.as_ref().is_some_and(|d| d.cols == 512));

    // Another frequency, then another rate, which opens the device again
    b.type_into("100 MHz", "101M");
    rows(&mut b, 2);
    assert_eq!((b.app.viewer.fc, b.app.live.cfg.fc), (101e6, 101e6));
    b.type_into("1 MSps", "2M");
    rows(&mut b, 2);
    assert_eq!((b.app.viewer.fs, b.app.viewer.freq), (2e6, View::new(100e6, 102e6)));
    b.type_into("2 MSps", "30M");
    assert_eq!(b.app.viewer.status, "simulator sample rate is limited to 20 MS/s");
    assert_eq!(b.app.live.cfg.rate, 2e6);
    b.press(Key::A);
    b.press(Key::ArrowRight);

    b.click("Stop");
    b.frame(vec![]);
    assert!(!b.app.live.running() && b.shows("not streaming"));
    b.source("File");
    assert!(!b.app.live.on && b.app.viewer.status.starts_with("Back to "));
    let v = &b.app.viewer;
    assert_eq!((v.freq, v.fs, v.db), file_view);
    b.settle();
}
fn h_gen(b: &Bench) -> u64 {
    b.app.live.history.as_ref().unwrap().gen
}

/// The choice of a device: what the driver can do, and the profile of the configuration.
#[test]
fn device_choice() {
    use wvt_live::device::{DeviceInfo, StreamConfig};
    #[derive(Debug)]
    struct Book;
    impl super::DeviceBook for Book {
        fn scan(&self) -> Vec<DeviceInfo> {
            let d = |driver: &str, args: &str| DeviceInfo {
                driver: driver.into(),
                args: args.into(),
                ..Default::default()
            };
            vec![d("rtlsdr", "0"), d("bb", "7"), d("zmq", "10.0.0.1:5600"), d("sim", "")]
        }
        fn choice(&self, all: &[DeviceInfo], _: bool) -> Option<usize> {
            all.iter().position(|d| d.driver == "bb")
        }
        fn apply(&self, d: &DeviceInfo, c: &mut StreamConfig) -> bool {
            if d.driver == "bb" {
                (c.fc, c.rate, c.gain) = (433e6, 9e6, 99.0);
            }
            d.driver == "bb"
        }
    }
    let v = Viewer::new(Defaults::default(), Arc::new(|| ()));
    let mut l = super::Live::new(&LiveDefaults { book: Arc::new(Book), ..Default::default() }, &v);
    let mut v = v;
    l.enter(&mut v);
    let start = Instant::now();
    while l.scanning() {
        l.poll(&mut v);
        assert!(start.elapsed() < Duration::from_secs(10));
    }
    // The configuration's default with its profile, inside what a BB60 does
    assert_eq!((l.cfg.driver.as_str(), l.cfg.args.as_str(), l.cfg.fc), ("bb", "7", 433e6));
    assert_eq!((l.cfg.rate, l.cfg.gain), (10e6, 20.0));
    let devices = l.devices.clone();
    l.defaults.book = LiveDefaults::default().book;
    l.select(&devices[0]);
    assert_eq!((l.cfg.rate, l.cfg.gain), (2.4e6, 30.0), "not the rate and the level of the BB60");
    l.select(&devices[2]);
    assert_eq!(l.cfg.args, "10.0.0.1:5600");
    // A chosen device stays when it is not in the next scan.
    l.defaults.book = Arc::new(Book);
    l.devices.clear();
    l.scan(&v);
    while l.scanning() {
        l.poll(&mut v);
    }
    assert_eq!(l.cfg.driver, "zmq");
}

impl Bench {
    /// The simulator streams.
    fn stream(&mut self, rate: f64) {
        self.app.live.start_with(&StreamConfig { rate, ..Default::default() }, &mut self.app.viewer);
        assert_eq!(self.app.live.error, "");
        self.wait("rows", |b| b.app.live.rows_received > 10);
    }
    fn wait(&mut self, what: &str, done: impl Fn(&Bench) -> bool) {
        let start = Instant::now();
        while !done(self) {
            self.frame(vec![]);
            assert!(start.elapsed() < Duration::from_secs(30), "{what}: {}", self.app.viewer.status);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Record, the name and the marks while it runs, and the recording in the file mode.
#[test]
fn live_recording() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Bench::new();
    b.app.set_live(true);
    b.app.live.out.prefix = dir.path().join("new/cap").to_str().unwrap().into();
    b.frame(vec![]);
    b.click("Record"); // not enabled
    assert!(!b.app.live.engine.recorder().active());
    b.stream(1e6);
    b.click("Record");
    b.wait("samples", |b| b.app.live.engine.recorder().status().samples > 300_000);
    b.frame(vec![]);
    assert!(b.shows("REC ") && b.shows("buffer ") && b.shows(" | REC "));
    // One rate, and no way out to the file.
    b.source("File");
    assert!(b.app.live.on);
    b.click("Stop recording");
    b.frame(vec![]);
    assert!(b.shows("Saved cap_") && !b.app.live.engine.recorder().active());
    let s = b.app.live.engine.recorder().status();
    b.click("Open recording");
    assert!(!b.app.live.on && !b.app.live.running());
    let v = &b.app.viewer;
    assert_eq!((v.path(), v.fs, v.fc, v.seg.1), (s.data_path.as_ref(), 1e6, 100e6, s.samples));
    b.settle();

    // An error is shown, and does not end the stream.
    std::fs::write(dir.path().join("file"), "").unwrap();
    b.app.live.out.prefix = dir.path().join("file/cap").to_str().unwrap().into();
    b.app.set_live(true);
    b.stream(1e6);
    b.click("Record");
    b.frame(vec![]);
    assert!(b.app.viewer.status.starts_with("Recording failed: ") && b.app.live.running());
}

/// The signals of the simulator in the channel: marked, then each one recorded.
#[test]
fn live_signals() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Bench::new();
    b.app.live.params.rows_per_sec = 100.0;
    b.stream(2.4e6);
    b.app.viewer.set_channel(780e3, 100e3);
    b.click("Detect");
    b.wait("a signal", |b| b.app.live.out.signals.detector().signals().iter().any(|s| s.active));
    // Two carriers and the FM signal are always on, also outside the channel.
    b.wait("the text", |b| b.shows("3 on"));
    let prefix = dir.path().join("cap");
    let mut o = b.app.live.out.signals.options;
    (o.trigger.before_s, o.trigger.after_s, o.count) = (0.05, 0.02, 2);
    let record = RecordConfig { name: OutputName::Prefix(prefix.to_str().unwrap().into()), ..Default::default() };
    b.app.live.detect(o, true, Some(&record));
    // A signal can start before the next frame: then it waits after that recording.
    b.wait("the wait", |b| b.shows("waiting to record"));
    b.wait("two recordings", |b| b.app.live.out.signals.recordings() == 2);
    b.frame(vec![]);
    assert!(b.app.viewer.status.starts_with("Recorded ") && !b.shows("waiting to record"));
    let mut names: Vec<String> =
        std::fs::read_dir(dir.path()).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
    names.retain(|n| n.ends_with(".sigmf-data"));
    names.sort();
    assert!(names.len() == 2 && names[0].contains("_sig0001_") && names[1].contains("_sig0002_"), "{names:?}");
    // Off ends the wait and takes the boxes away.
    b.app.live.detect(o, true, Some(&record));
    b.click("Detect");
    assert!(!b.app.live.out.signals.armed() && !b.shows(" on"));
}

/// One wvt publishes, the other one shows the stream and must not send it back.
#[test]
fn live_publishing() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut a = Bench::new();
    a.stream(1e6);
    assert!(a.shows("*:5600"));
    a.app.live.out.publish.address = format!("127.0.0.1:{free}");
    a.frame(vec![]);
    a.click("Publish");
    assert_eq!(a.app.viewer.status, format!("Publishing to 127.0.0.1:{free}"));
    a.frame(vec![]);
    assert!(a.shows("0 subscribers") && a.shows(" | PUB "));

    let mut b = Bench::new();
    let zmq = StreamConfig { driver: "zmq".into(), args: format!("127.0.0.1:{free}"), ..Default::default() };
    assert!(b.app.live.start_with(&zmq, &mut b.app.viewer), "{}", b.app.live.error);
    b.wait("the stream", |b| b.app.live.rows_received > 5);
    assert_eq!((b.app.viewer.fs, b.app.viewer.fc), (1e6, 100e6));
    a.wait("the subscriber", |a| a.shows("1 subscriber"));
    let mut back = b.app.live.out.publish.clone();
    back.address = format!("*:{free}");
    assert!(!b.app.live.start_publishing(&back, &mut b.app.viewer));
    assert!(b.app.viewer.status.contains("would come back to this wvt"));

    a.click("Stop publishing");
    assert_eq!(a.app.viewer.status, "Stopped publishing");
    a.frame(vec![]);
    assert!(a.shows("Publish") && !a.shows("PUB "));
}

/// The audio of a stream: play, record, another device setting, and the end of the stream.
#[test]
fn live_audio() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Bench::new();
    b.app.live.cfg.rate = 1e6;
    b.app.audio.open = true;
    b.app.audio.prefix = dir.path().join("audio").to_str().unwrap().into();
    b.app.set_live(true);
    b.frame(vec![]);
    b.frame(vec![]); // a new window is measured first
    b.click("Play"); // not enabled
    assert!(!b.app.audio.running() && b.shows("Live: no device streaming"));
    b.stream(1e6);
    b.app.viewer.set_channel(-125e3, 10e3); // a carrier
                                            // Without playing first
    b.click("Record audio");
    assert!(b.app.audio.running(), "{}", b.app.audio.error);
    b.wait("half a second", |b| {
        b.app.audio.stats.as_ref().and_then(|s| s.wav.as_ref()).is_some_and(|w| w.seconds > 0.5)
    });
    let st = b.app.audio.stats.clone().unwrap();
    assert!(st.live && st.channel_db > -60.0 && b.app.audio.playhead.is_none(), "{st:?}");
    let ring = b.app.live.engine.ring().unwrap();
    b.click("Stop recording");
    b.wait("the end of the file", |b| b.app.audio.stats.as_ref().is_some_and(|s| s.wav.is_none()));
    let wav = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap();
    assert!(wav.metadata().unwrap().len() > 48_000, "16 bits, over 0.5 s");

    // The device opens again: the audio goes on with the new stream.
    b.app.live.cfg.rate = 2e6;
    assert!(b.app.live.start(&mut b.app.viewer));
    b.wait("rows", |b| b.app.live.rows_received > 5);
    assert!(b.app.audio.running() && !Arc::ptr_eq(&ring, &b.app.live.engine.ring().unwrap()));
    b.app.live.engine.stop();
    b.frame(vec![]);
    assert!(!b.app.audio.running());
    assert_eq!(b.app.audio.message, "Audio stopped (device stopped)");
}
