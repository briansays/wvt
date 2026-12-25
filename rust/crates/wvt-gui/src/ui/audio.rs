//! The audio window: demodulates a channel of the recording or of the live stream and plays it, or
//! writes it to a WAV file.
use std::sync::Arc;

use bstr::{BStr, ByteSlice};
use egui::{Color32, ComboBox, Context, ProgressBar, RichText, ScrollArea, Slider, SliderClamping, Ui, Window};
use wvt_audio::demod::{AudioMode, AudioParams, Deemphasis};
use wvt_audio::engine::{AudioEngine, Output, Stats};
use wvt_audio::export::{self, WavExportConfig, WavExportJob};
use wvt_audio::output;
use wvt_common::num::fmt_si;
use wvt_common::{log_error, os};
use wvt_dsp::engine::Source;
use wvt_io::wav::wav_path;

use super::device::tip;
use super::fields::{choose, row, si_field, weak, width, ERROR, GOOD, LINE, WARN};
use super::live::Live;
use super::stream::{prefix_field, red_button, RECORDING};
use crate::axis::View;
use crate::plot::{em, Plot};
use crate::viewer::{Defaults, Viewer};

const HEAD: Color32 = Color32::from_rgb(77, 255, 115);
const CHANNEL: Color32 = Color32::from_rgb(255, 158, 51);
const METER: Color32 = Color32::from_rgb(56, 140, 75);
/// Shorter views would page faster than the plots can be computed (s).
const LEAST_FOLLOWED: f64 = 0.25;

/// The part of the file to play and to write.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Range {
    FromView,
    View,
    Markers,
    All,
}
impl Range {
    const ALL: [Range; 4] = [Self::FromView, Self::View, Self::Markers, Self::All];
    fn name(self, segment: bool) -> &'static str {
        match self {
            Self::FromView => "From view start",
            Self::View => "View",
            Self::Markers => "Time markers",
            Self::All if segment => "Whole segment",
            Self::All => "Whole file",
        }
    }
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioStart {
    /// The window opens with these and plays.
    pub play: Option<AudioParams>,
    /// "" = that of the system.
    pub device: String,
    pub volume_db: f64,
}
impl Default for AudioStart {
    fn default() -> Self {
        AudioStart { play: None, device: String::new(), volume_db: -6.0 }
    }
}

pub struct Audio {
    pub open: bool,
    pub params: AudioParams,
    /// Use the channel of the viewer.
    pub follow: bool,
    pub range: Range,
    pub looped: bool,
    /// The view goes on with the playhead.
    pub follow_view: bool,
    volume_db: f64,
    mute: bool,
    device: String,
    /// Looked up when the list opens.
    devices: Option<Vec<String>>,
    pub prefix: String,

    engine: Option<AudioEngine>,
    /// What plays.
    source: Source,
    pub stats: Option<Stats>,
    /// Seconds.
    pub playhead: Option<f64>,
    /// It is being dragged: it plays from there at the end.
    dragged: bool,
    peak_db: f32,
    peak_at: f64,
    job: Option<WavExportJob>,
    pub written: export::Status,
    pub error: String,
    pub message: String,
}

impl Audio {
    pub fn new(d: &Defaults) -> Audio {
        Audio {
            open: false,
            params: AudioParams::default(),
            follow: true,
            range: Range::FromView,
            looped: false,
            follow_view: true,
            volume_db: -6.0,
            mute: false,
            device: String::new(),
            devices: None,
            prefix: os::join(&d.audio_folder, "audio").to_string(),
            engine: None,
            source: Source::default(),
            stats: None,
            playhead: None,
            dragged: false,
            peak_db: -200.0,
            peak_at: 0.0,
            job: None,
            written: export::Status::default(),
            error: String::new(),
            message: String::new(),
        }
    }
    pub fn start(&mut self, s: &AudioStart, v: &mut Viewer, live: Option<&Live>) {
        self.device.clone_from(&s.device);
        self.volume_db = s.volume_db.clamp(-60.0, 20.0);
        let Some(p) = s.play else { return };
        self.params = p;
        if self.follow {
            v.demod.chan_on = true;
            v.demod.chan.bw = p.bw;
        }
        self.open = true;
        if let Some(l) = live.filter(|l| l.running()) {
            self.play_live(v, l, true);
        } else if live.is_none() && v.file.is_some() {
            self.play(v, None);
        }
    }

    pub fn running(&self) -> bool {
        self.engine.as_ref().is_some_and(AudioEngine::running)
    }
    /// The playhead moves, or a file is being written.
    pub fn moving(&self) -> bool {
        // A live stream wakes the window by itself.
        self.written.active || self.stats.as_ref().is_some_and(|s| !s.live && !s.paused && !s.finished)
    }

    pub fn set_mode(&mut self, mode: AudioMode, v: &mut Viewer) {
        self.params.mode = mode;
        self.params.bw = mode.default_bw();
        self.params.deemphasis = if mode == AudioMode::Wfm { Deemphasis::Us75 } else { Deemphasis::Off };
        if self.follow {
            v.demod.chan_on = true;
            v.demod.chan.bw = self.params.bw.min(v.fs);
        }
    }
    fn sync_channel(&mut self, v: &Viewer) {
        if self.follow && v.demod.chan_on {
            (self.params.offset, self.params.bw) = (v.demod.chan.offset, v.demod.chan.bw);
        }
    }
    /// Samples, inside the segment.
    fn samples(&self, v: &Viewer) -> (i64, i64) {
        let at = |t: f64| ((t * v.fs).round() as i64).clamp(v.seg.0, v.seg.1.max(v.seg.0));
        let [a, b] = v.time_markers;
        match self.range {
            Range::FromView => (at(v.time.min), v.seg.1),
            Range::View => (at(v.time.min), at(v.time.max)),
            Range::Markers => (at(a.min(b)), at(a.max(b))),
            Range::All => v.seg,
        }
    }

    /// The engine, for the channel of the viewer.
    fn prepare(&mut self, v: &mut Viewer) -> &mut AudioEngine {
        if self.follow && !v.demod.chan_on {
            v.demod.chan_on = true;
            v.demod.chan.bw = self.params.bw.min(v.fs);
        }
        self.sync_channel(v);
        let wake = v.wake.clone();
        let engine = self.engine.get_or_insert_with(|| AudioEngine::new(move || wake()));
        engine.set_volume(self.volume_db, self.mute);
        engine
    }
    fn started(&mut self, r: Result<(), String>, v: &mut Viewer) -> bool {
        self.stats = self.engine.as_ref().and_then(AudioEngine::stats);
        self.error = r.err().unwrap_or_default();
        if self.error.is_empty() {
            self.message.clear();
            return true;
        }
        log_error!("app", "audio: {}", self.error);
        v.status = format!("Audio: {}", self.error);
        false
    }
    /// The stream of a device. `card`: it needs the sound card.
    pub fn play_live(&mut self, v: &mut Viewer, live: &Live, card: bool) -> bool {
        self.prepare(v);
        let output = match card {
            _ if cfg!(test) => Output::None,
            true => Output::Require(&self.device),
            false => Output::Optional(&self.device),
        };
        let r = match (&mut self.engine, live.engine.ring()) {
            (Some(engine), Some(ring)) => {
                let r = engine.start_live(ring, live.stats.fmt, live.stats.rate, &self.params, output);
                engine.note_fresh(live.engine.fresh_from());
                r
            }
            _ => Err("start a device first".into()),
        };
        self.started(r, v)
    }
    /// From a sample, or from the start of the range.
    pub fn play(&mut self, v: &mut Viewer, from: Option<i64>) {
        self.prepare(v);
        let mut range = self.samples(v);
        if let Some(from) = from.filter(|s| !(range.0..range.1).contains(s)) {
            range = (from, v.seg.1);
        }
        self.source = v.source();
        // The tests have no sound card.
        let output = if cfg!(test) { Output::None } else { Output::Require(&self.device) };
        let from = from.unwrap_or(range.0);
        let Some(engine) = &mut self.engine else { return };
        let r = engine.start_file(&self.source, range, from, self.looped, &self.params, output);
        self.started(r, v);
    }
    /// Shift+click on a plot.
    pub fn play_from(&mut self, t: f64, v: &mut Viewer) {
        let at = ((t * v.fs).round() as i64).clamp(v.seg.0, v.seg.1.max(v.seg.0));
        let (a, b) = self.samples(v);
        if self.running() && (a..b).contains(&at) {
            self.pause(false);
            self.seek(at);
            return;
        }
        self.open = true;
        self.play(v, Some(at));
    }
    pub fn stop(&mut self, why: &str) {
        if let Some(engine) = &mut self.engine {
            engine.stop();
        }
        if !why.is_empty() {
            self.message = why.into();
        }
        (self.stats, self.playhead, self.dragged) = (None, None, false);
    }
    /// Goes on from a sample, also in a pause.
    pub fn seek(&self, sample: i64) {
        if let Some(engine) = &self.engine {
            engine.seek(sample);
        }
    }
    pub fn pause(&mut self, on: bool) {
        if let Some(engine) = &self.engine {
            engine.set_paused(on);
        }
    }

    pub fn write_wav(&mut self, v: &mut Viewer) {
        self.sync_channel(v);
        let (s0, s1) = self.samples(v);
        let path = wav_path(self.prefix.as_bytes(), v.fc + self.params.offset, self.params.mode.name());
        let c = WavExportConfig { src: v.source(), s0, s1, params: self.params, path };
        match WavExportJob::start(c) {
            Ok(job) => {
                self.error.clear();
                self.written = job.status();
                self.job = Some(job);
            }
            Err(e) => {
                log_error!("app", "WAV export: {e}");
                self.error = e;
            }
        }
    }
    fn poll_wav(&mut self, v: &mut Viewer) {
        let Some(job) = &self.job else { return };
        self.written = job.status();
        let s = &self.written;
        if s.active {
            return;
        }
        let name = BStr::new(os::base_name(&s.path));
        self.message = match s.error.as_str() {
            "" => format!("Wrote {name} ({})", fmt_si(s.seconds, "s", 4)),
            e => format!("WAV export {e}: {name}"),
        };
        if !s.error.is_empty() && s.error != "cancelled" {
            log_error!("app", "{}", self.message);
        }
        v.status.clone_from(&self.message);
        self.job = None;
    }

    /// Before the plots of a frame.
    pub(super) fn poll(&mut self, ctx: &Context, v: &mut Viewer, live: Option<&Live>) {
        self.poll_wav(v);
        if !self.running() {
            (self.stats, self.playhead) = (None, None);
        } else if let Some(l) = live {
            self.poll_live(ctx, v, l);
        } else if self.source != v.source() {
            self.stop("Audio stopped (source changed)");
        } else {
            let (now, held) = ctx.input(|i| (i.time, i.pointer.primary_down()));
            self.sync_channel(v);
            self.follow_engine(v, now, held);
        }
        if self.moving() {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }
    fn poll_live(&mut self, ctx: &Context, v: &mut Viewer, live: &Live) {
        let playing = self.engine.as_ref().and_then(AudioEngine::live_ring).cloned();
        let Some(ring) = live.engine.ring() else {
            self.stop("Audio stopped (device stopped)");
            return;
        };
        // The device started again.
        if !playing.is_some_and(|p| Arc::ptr_eq(&p, &ring)) && !self.play_live(v, live, true) {
            return;
        }
        if let Some(engine) = &self.engine {
            engine.note_fresh(live.engine.fresh_from());
        }
        self.sync_channel(v);
        self.follow_engine(v, ctx.input(|i| i.time), false);
    }
    fn follow_engine(&mut self, v: &mut Viewer, now: f64, held: bool) {
        let Some(engine) = &self.engine else { return };
        engine.set_params(&self.params);
        engine.set_volume(self.volume_db, self.mute);
        engine.set_loop(self.looped);
        self.stats = engine.stats();
        let Some(st) = &self.stats else { return };
        let fallen = self.peak_db - (20.0 * (now - self.peak_at)) as f32;
        (self.peak_db, self.peak_at) = (st.peak_db.max(fallen), now);
        if self.dragged {
            if !held {
                self.dragged = false;
                if let Some(t) = self.playhead {
                    engine.seek((t * v.fs).round() as i64);
                }
            }
            return;
        }
        let before = self.playhead;
        self.playhead = st.pos.filter(|_| !st.live).map(|s| s / v.fs);
        // The next page when it goes over the right edge of the view.
        let over = |(a, b): (f64, f64)| a <= v.time.max && b > v.time.max;
        let span = v.time.span();
        if let Some((_, t)) = before.zip(self.playhead).filter(|p| over(*p)) {
            if self.follow_view && span >= LEAST_FOLLOWED {
                v.set_view(t - 0.05 * span, t + 0.95 * span);
            }
        }
    }
    fn move_head(&mut self, t: f64, v: &Viewer) {
        self.playhead = Some(t.max(v.begin()).min(v.end()));
        self.dragged = true;
    }

    // --- on the plots -------------------------------------------------------
    /// The channel, when it is not that of the viewer.
    pub(super) fn channel(&mut self, p: &mut Plot, v: &Viewer) {
        if !self.open || self.follow {
            return;
        }
        let mut center = v.fc + self.params.offset;
        let half = self.params.bw / 2.0;
        let band = p.area(View::new(center - half, center + half), p.y_view());
        p.painter().rect_filled(band, 0.0, Color32::from_rgba_unmultiplied(255, 160, 50, 40));
        if p.drag_x("audio", &mut center, CHANNEL, 1.5) {
            self.params.offset = center - v.fc;
        }
    }
    pub(super) fn head(&mut self, p: &mut Plot, v: &Viewer, upright: bool) {
        let Some(mut t) = self.playhead else { return };
        let moved = match upright {
            true => p.drag_x("playhead", &mut t, HEAD, 2.0),
            false => p.drag_y("playhead", &mut t, HEAD, 2.0),
        };
        if moved {
            self.move_head(t, v);
        }
    }

    // --- the window ---------------------------------------------------------
    /// `generator`: that window is open too.
    pub(super) fn window(
        &mut self,
        ctx: &Context,
        v: &mut Viewer,
        dialogs: bool,
        live: Option<&Live>,
        generator: bool,
    ) {
        if !self.open {
            return;
        }
        let mut open = true;
        let screen = ctx.content_rect();
        // Beside the generator.
        let left = LINE * if generator { 66.0 } else { 31.0 };
        let at = [(screen.right() - left).max(0.0), LINE * 3.0];
        let height = (screen.height() - LINE * 5.0).min(LINE * 40.0);
        let window = Window::new("Audio").open(&mut open).collapsible(false).default_pos(at);
        window.default_size([LINE * 29.0, height]).min_width(LINE * 22.0).show(ctx, |ui| {
            ScrollArea::vertical().show(ui, |ui| {
                match live {
                    Some(l) => self.live_transport(ui, v, l),
                    None => self.transport(ui, v),
                }
                heading(ui, "Demodulator");
                form(ui, "demodulator", |ui| self.demodulator(ui, v));
                heading(ui, "Output");
                form(ui, "output", |ui| self.output(ui, v, live.is_some()));
                heading(ui, "WAV (48 kHz, 16-bit mono)");
                self.wav(ui, v, dialogs, live);
                ui.separator();
                self.state(ui);
            });
        });
        self.open = open;
    }

    fn live_transport(&mut self, ui: &mut Ui, v: &mut Viewer, live: &Live) {
        let running = self.running();
        ui.horizontal(|ui| {
            let button = |text, ems: f32| egui::Button::new(text).min_size(egui::vec2(em(ui) * ems, 0.0));
            let (play, live_now, stop) = (button("Play", 5.0), button("Live", 5.0), button("Stop", 4.0));
            if running {
                ui.add_enabled(false, live_now);
            } else {
                let r = ui.add_enabled(live.running(), play);
                let r = r.on_hover_text("Play the selected channel of the live stream");
                if r.on_disabled_hover_text("Start a device first").clicked() {
                    self.play_live(v, live, true);
                }
            }
            if ui.add_enabled(running, stop).clicked() {
                self.stop("");
            }
            self.meter(ui, running);
        });
        let name = if live.running() { live.stats.description.to_str_lossy() } else { "no device streaming".into() };
        ui.label(weak(format!("Live: {name}")));
    }
    /// Writes the audio of the stream, also while nothing plays, and without a sound card.
    fn record_audio(&mut self, v: &mut Viewer, live: &Live) {
        if !self.running() && !self.play_live(v, live, false) {
            return;
        }
        let path = wav_path(self.prefix.as_bytes(), v.fc + self.params.offset, self.params.mode.name());
        let r = self.engine.as_ref().map_or(Ok(()), |e| e.start_wav(path.as_ref()));
        self.error = r.err().unwrap_or_default();
        if !self.error.is_empty() {
            log_error!("app", "WAV recording: {}", self.error);
        }
    }
    fn live_wav(&mut self, ui: &mut Ui, v: &mut Viewer, live: &Live) {
        ui.horizontal(|ui| {
            if let Some(w) = self.stats.as_ref().and_then(|s| s.wav.as_ref()) {
                if red_button(ui, true, "Stop recording").clicked() {
                    if let Some(engine) = &self.engine {
                        engine.stop_wav();
                    }
                }
                let text = format!("REC {}", fmt_si(w.seconds, "s", 4));
                ui.colored_label(RECORDING, text).on_hover_text(w.path.to_string());
                return;
            }
            let about = "Record the demodulated audio to a WAV file (plays too, if a sound device is available)";
            let r = ui.add_enabled(live.running(), egui::Button::new("Record audio"));
            if tip(r, about).clicked() {
                self.record_audio(v, live);
            }
        });
        if let Some(st) = self.stats.as_ref().filter(|s| !s.wav_error.is_empty()) {
            ui.colored_label(ERROR, format!("WAV: {}", st.wav_error));
        }
    }
    fn meter(&self, ui: &mut Ui, running: bool) {
        // The highest level of a while, from -60 to 0 dBFS.
        let part = if running { ((self.peak_db + 60.0) / 60.0).clamp(0.0, 1.0) } else { 0.0 };
        let known = running && self.peak_db > -100.0;
        let text = if known { format!("{:.0} dBFS", self.peak_db) } else { "-".into() };
        let color = match part {
            0.0 => Color32::TRANSPARENT,
            _ if self.peak_db > -1.0 => ERROR,
            _ => METER,
        };
        let bar = ProgressBar::new(part).text(text).fill(color).corner_radius(3);
        ui.add(bar).on_hover_text("Output level (after volume)");
    }

    fn transport(&mut self, ui: &mut Ui, v: &mut Viewer) {
        let (paused, finished) = self.stats.as_ref().map_or((false, false), |s| (s.paused, s.finished));
        let running = self.running();
        ui.horizontal(|ui| {
            let button = |text, ems: f32| egui::Button::new(text).min_size(egui::vec2(em(ui) * ems, 0.0));
            let (first, stop) = match (running, paused, finished) {
                (true, true, false) => (button("Resume", 5.0), button("Stop", 4.0)),
                (true, false, false) => (button("Pause", 5.0), button("Stop", 4.0)),
                _ => (button("Play", 5.0), button("Stop", 4.0)),
            };
            let tip = "Play the selected range of the file (Shift+click a plot to play from there)";
            let r = ui.add_enabled(v.file.is_some(), first).on_hover_text(tip);
            if r.on_disabled_hover_text("Open a file first").clicked() {
                if running && !finished {
                    self.pause(!paused);
                } else {
                    self.play(v, None);
                }
            }
            if ui.add_enabled(running, stop).clicked() {
                self.stop("");
            }
            self.meter(ui, running);
        });
        if v.file.is_none() {
            ui.label(weak("No file loaded"));
            return;
        }
        ui.label(weak(format!("File: {}", os::base_name(v.path()).to_str_lossy())));
        if let Some(mut t) = self.playhead {
            let seconds = |t: f64, _: std::ops::RangeInclusive<usize>| fmt_si(t, "s", 5);
            let r = slider(ui, 9.0, Slider::new(&mut t, v.begin()..=v.end()).custom_formatter(seconds));
            if r.on_hover_text("Play position (also draggable on the plots)").changed() {
                self.move_head(t, v);
            }
        }
    }

    fn demodulator(&mut self, ui: &mut Ui, v: &mut Viewer) {
        let mut mode = self.params.mode;
        let changed = row(ui, "Mode", "", |ui| {
            choose(ui, "mode", &mut mode, FIELD, AudioMode::ALL.map(|m| (m, m.name().into())))
        });
        if changed {
            self.set_mode(mode, v);
        }
        let tip = "Follow: use the viewer's channel (the cyan lines; Ctrl+click the spectrum or waterfall to tune).\n\
                   Otherwise the audio channel is the orange line.";
        row(ui, "Channel", tip, |ui| ui.checkbox(&mut self.follow, "Follow viewer channel"));
        let p = &mut self.params;
        let free = !self.follow;
        let tip = "Passband center relative to the center frequency.\n\
                   USB: the carrier is at the lower edge; LSB: at the upper edge.";
        let field = |ui: &mut Ui, name: &str, tip: &str, v: f64| {
            row(ui, name, tip, |ui| ui.add_enabled_ui(free, |ui| si_field(ui, name, v, "Hz", FIELD, "")).inner)
        };
        p.offset = field(ui, "Offset", tip, p.offset).unwrap_or(p.offset);
        if let Some(bw) = field(ui, "Bandwidth", "", p.bw) {
            p.bw = bw.min(v.fs).max(50.0);
        }
        if p.mode == AudioMode::Cw {
            row(ui, "BFO pitch", "Tone pitch of a carrier at the passband center", |ui| {
                slider(ui, 6.0, Slider::new(&mut p.bfo, 200.0..=1500.0).suffix(" Hz").fixed_decimals(0))
            });
        }
        if matches!(p.mode, AudioMode::Nfm | AudioMode::Wfm) {
            let tip = "50 us: Europe and most of the world; 75 us: Americas, Korea";
            row(ui, "De-emphasis", tip, |ui| {
                let all = Deemphasis::ALL.map(|d| (d, d.name().into()));
                choose(ui, "de-emphasis", &mut p.deemphasis, FIELD, all)
            });
        } else {
            let am = "Normalize the audio by the carrier level";
            let tip = if p.mode == AudioMode::Am { am } else { "Automatic gain control" };
            row(ui, "AGC", tip, |ui| ui.checkbox(&mut p.agc, ""));
        }
        row(ui, "Gain", "", |ui| {
            slider(ui, 6.0, Slider::new(&mut p.gain_db, -20.0..=60.0).suffix(" dB").fixed_decimals(0))
        });
        row(ui, "Squelch", "Mute the audio while the channel power is below the threshold", |ui| {
            ui.checkbox(&mut p.squelch, "");
            let level = Slider::new(&mut p.squelch_db, -140.0..=0.0).suffix(" dBFS").fixed_decimals(0);
            ui.add_enabled_ui(p.squelch, |ui| slider(ui, 6.0, level));
        });
        if let Some(st) = &self.stats {
            row(ui, "Channel power", "", |ui| {
                ui.label(format!("{:.1} dBFS", st.channel_db));
                if p.squelch {
                    ui.label(if st.squelch_open { RichText::new("open").color(GOOD) } else { weak("closed") });
                }
            });
        }
    }

    fn output(&mut self, ui: &mut Ui, v: &Viewer, live: bool) {
        row(ui, "Volume", "", |ui| {
            ui.checkbox(&mut self.mute, "Mute");
            slider(ui, 6.0, Slider::new(&mut self.volume_db, -60.0..=20.0).suffix(" dB").fixed_decimals(0));
        });
        row(ui, "Device", "Sound output device (applies on the next Play)", |ui| {
            if output::BUILT {
                self.device_list(ui);
            } else {
                let tip = "This wvt was built without the feature audio. WAV export still works.";
                ui.colored_label(WARN, "built without playback").on_hover_text(tip);
            }
        });
        if live {
            return;
        }
        let tip = "Part of the file to play and to export (always inside the loaded segment)";
        row(ui, "Range", tip, |ui| {
            let all = Range::ALL.map(|r| (r, r.name(v.segment_active()).into()));
            choose(ui, "range", &mut self.range, FIELD, all)
        });
        row(ui, "", "", |ui| {
            ui.checkbox(&mut self.looped, "Loop");
            let least = fmt_si(LEAST_FOLLOWED, "s", 3);
            let tip = format!("Page the view forward when the playhead leaves it\n(views of {least} or more)");
            ui.checkbox(&mut self.follow_view, "Follow playhead").on_hover_text(tip);
        });
    }
    fn device_list(&mut self, ui: &mut Ui) {
        const SYSTEM: &str = "System default";
        let now = if self.device.is_empty() { SYSTEM } else { &self.device }.to_string();
        ComboBox::from_id_salt("device").selected_text(now).width(width(ui, FIELD)).show_ui(ui, |ui| {
            let devices = self.devices.get_or_insert_with(|| match output::devices() {
                Ok(all) => all.into_iter().map(|d| d.name).collect(),
                Err(e) => {
                    log_error!("app", "{e}");
                    self.error = e;
                    Vec::new()
                }
            });
            ui.selectable_value(&mut self.device, String::new(), SYSTEM);
            for d in devices.iter() {
                ui.selectable_value(&mut self.device, d.clone(), d);
            }
            if ui.selectable_label(false, "(rescan)").clicked() {
                self.devices = None;
            }
        });
    }

    fn wav(&mut self, ui: &mut Ui, v: &mut Viewer, dialogs: bool, live: Option<&Live>) {
        form(ui, "wav", |ui| {
            row(ui, "File prefix", "Date, time, frequency and mode are added to the name", |ui| {
                prefix_field(ui, &mut self.prefix, FIELD, dialogs);
            });
        });
        if let Some(l) = live {
            self.live_wav(ui, v, l);
        } else if self.written.active {
            ui.horizontal(|ui| {
                let bar = ProgressBar::new(self.written.progress as f32).show_percentage();
                ui.add(bar.desired_width(ui.available_width() - em(ui) * 5.0));
                if let (true, Some(job)) = (ui.button("Cancel").clicked(), &mut self.job) {
                    job.cancel();
                }
            });
        } else {
            ui.horizontal(|ui| {
                let tip = "Demodulate the range to a WAV file, faster than real time";
                let save = ui.add_enabled(v.file.is_some(), egui::Button::new("Save WAV")).on_hover_text(tip);
                if save.clicked() {
                    self.write_wav(v);
                }
                let (s0, s1) = self.samples(v);
                let seconds = fmt_si((s1 - s0) as f64 / v.fs, "s", 4);
                ui.label(weak(format!("{}, {seconds}", self.range.name(v.segment_active()))));
            });
        }
        if !self.message.is_empty() {
            ui.label(weak(&self.message));
        }
    }

    fn state(&self, ui: &mut Ui) {
        if !self.error.is_empty() {
            ui.colored_label(ERROR, &self.error);
        }
        let Some(st) = &self.stats else {
            if self.written.active {
                ui.label(weak(format!("Exporting {}", os::base_name(&self.written.path).to_str_lossy())));
            }
            return;
        };
        if st.live && st.device.is_none() && !st.error.is_empty() {
            ui.colored_label(WARN, format!("No sound output ({}); recording only", st.error));
        } else if !st.error.is_empty() {
            ui.colored_label(ERROR, &st.error);
        }
        let (latency, rate) = (fmt_si(st.latency, "s", 3), fmt_si(st.if_rate, "Sps", 3));
        let drift = if st.live { format!(" | drift {:+.0} ppm", st.ppm) } else { String::new() };
        ui.label(weak(format!("{latency} latency | IF {rate} | DSP {:.0}%{drift}", st.load * 100.0)));
        if st.underruns > 0 || st.resyncs > 0 {
            let text = format!("underruns {}  resyncs {}", st.underruns, st.resyncs);
            ui.colored_label(WARN, text).on_hover_text(
                "Underrun: the sound card ran out of audio.\n\
                 Resync: the demodulator fell behind the stream and skipped ahead.",
            );
        }
        if st.load > 0.8 {
            ui.colored_label(WARN, "DSP behind: lower the sample rate");
        }
        if st.finished && !st.live {
            ui.label(weak("End of range"));
        }
    }
}

/// The width of the fields, in characters.
const FIELD: f32 = 36.0;

pub(super) fn form(ui: &mut Ui, name: &str, rows: impl FnOnce(&mut Ui)) {
    let grid = egui::Grid::new(name).num_columns(2).min_col_width(em(ui) * 7.0);
    grid.spacing([8.0, 4.0]).show(ui, rows);
}
fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(text);
        ui.add(egui::Separator::default().horizontal());
    });
}
/// As wide as the row, with room for a value of so many ems. It leaves a value that it can not show.
fn slider(ui: &mut Ui, value: f32, s: Slider) -> egui::Response {
    ui.scope(|ui| {
        let row = ui.available_width().min(em(ui) * 28.0);
        ui.spacing_mut().slider_width = (row - em(ui) * value).max(em(ui) * 4.0);
        ui.add(s.clamping(SliderClamping::Edits))
    })
    .inner
}
