//! The chain of the generator: recordings that play in turn, each with its own part, offset, level,
//! repeats and gap.
use bstr::ByteSlice;
use egui::{pos2, vec2, Align2, Color32, DragValue, ScrollArea, TextStyle, Ui};
use wvt_common::num::fmt_si;
use wvt_common::{log_error, os};
use wvt_io::meta::guess_meta;
use wvt_siggen::chain;
use wvt_siggen::params::{ChainItem, WaveformParams};
use wvt_siggen::preview::{Loaded, Preview};

use super::audio::form;
use super::fields::{elided, row, weak, ERROR, WARN};
use super::siggen::{
    between_markers, format_field, note, path_field, si, small_plot, value, Around, Generator, Note, ENVELOPE, FIELD,
    HALF,
};
use crate::axis::{Format, View};
use crate::dialogs;
use crate::plot::{em, text_width};

/// The items in the preview, in turn.
const SHADES: [(u8, u8, u8); 4] = [(90, 160, 255), (255, 160, 70), (190, 120, 255), (90, 220, 200)];
/// More plays than this are only a texture.
const MOST_SHOWN: usize = 400;

#[derive(Debug, Default)]
pub(super) struct Editor {
    pub selected: Option<usize>,
    add: String,
    file: String,
    note: Note,
}
#[derive(Clone, Copy)]
enum Change {
    /// With the next one.
    Swap(usize),
    Remove(usize),
}

impl Generator {
    /// Adds a recording. `viewer`: as the viewer reads its own file, or the part between its markers.
    pub(super) fn add_to_chain(&mut self, path: &[u8], viewer: Option<bool>, a: &Around) {
        let path = path.trim_ascii();
        if path.is_empty() {
            return;
        }
        let g = guess_meta(&os::expand_home(path));
        // The first one sets the rate and the center, so that it plays as recorded.
        if self.params.chain.is_empty() {
            let (rate, fc) = if viewer.is_some() { (Some(a.v.fs), Some(a.v.fc)) } else { (g.rate, g.fc) };
            if let Some(rate) = rate.filter(|r| *r != self.params.rate && !self.rate_locked(a)) {
                self.set_rate(rate, a);
            }
            self.params.fc = fc.filter(|_| !self.tx.on()).unwrap_or(self.params.fc);
        }
        if let (None, Err(e)) = (viewer, g.readable()) {
            log_error!("app", "chain: {e}");
            self.chain.note = (e, true);
            return;
        }
        let (mut c, mut text) = chain::make_item(path, &self.params);
        if let Some(markers) = viewer {
            let shift = a.v.fc - self.params.fc;
            (c.fp, c.file_rate) = (a.v.fp, a.v.fs);
            c.offset = if shift.abs() < self.params.rate / 2.0 { shift } else { 0.0 };
            text = "settings from the viewer".into();
            if markers {
                (c.start, c.len) = between_markers(a.v);
            }
        }
        self.chain.note = (text, false);
        self.params.chain.push(c);
        self.chain.selected = Some(self.params.chain.len() - 1);
    }

    pub(super) fn chain_section(&mut self, ui: &mut Ui, a: &mut Around) {
        let p = &self.params;
        let of_these = |r: &&Preview| r.req.p.chain == p.chain && r.req.p.rate == p.rate;
        let shown = self.preview.as_ref().filter(of_these);
        let items: Vec<_> = shown.map_or(Vec::new(), |r| r.items.clone());
        let total = shown.filter(|r| r.error.is_empty() && !r.items.is_empty()).map(|r| {
            let samples: i64 = r.items.iter().flatten().map(|l| l.samples).sum();
            let (pass, n) = (fmt_si(r.pass_seconds, "s", 4), fmt_si(samples as f64, "S", 3));
            format!("{pass} per pass, {n} loaded ({} as cf32)", fmt_si(samples as f64 * 8.0, "B", 3))
        });
        if let Some(change) = self.table(ui, &items) {
            self.change(change);
        }
        match self.chain.selected {
            Some(k) => {
                let c = &mut self.params.chain[k];
                ui.separator();
                ui.label(format!("Item {}: {}", k + 1, os::base_name(&c.path).to_str_lossy()));
                item_form(ui, c, self.params.rate, items.get(k));
                ui.separator();
            }
            None if !self.params.chain.is_empty() => {
                ui.label(weak("Click a row to edit its segment, offset, level, plays and gap."));
            }
            None => {}
        }
        form(ui, "chain", |ui| self.chain_rows(ui, a));
        note(ui, &self.chain.note);
        if let Some(text) = total {
            ui.label(weak(text));
        }
    }

    fn change(&mut self, change: Change) {
        let (all, sel) = (&mut self.params.chain, &mut self.chain.selected);
        match change {
            Change::Swap(k) => {
                all.swap(k, k + 1);
                *sel = sel.map(|s| {
                    if s == k {
                        k + 1
                    } else if s == k + 1 {
                        k
                    } else {
                        s
                    }
                });
            }
            Change::Remove(k) => {
                all.remove(k);
                *sel = sel.filter(|s| *s != k).map(|s| if s > k { s - 1 } else { s });
            }
        }
    }

    fn table(&mut self, ui: &mut Ui, loaded: &[Result<Loaded, String>]) -> Option<Change> {
        if self.params.chain.is_empty() {
            ui.label(weak("no recordings yet: add one below"));
            return None;
        }
        let (mut change, count) = (None, self.params.chain.len());
        let (line, name_width) = (em(ui) * 1.7, em(ui) * 9.0);
        ScrollArea::vertical().id_salt("chain").max_height(line * 9.0).show(ui, |ui| {
            egui::Grid::new("chain table").num_columns(8).striped(true).spacing([8.0, 3.0]).show(ui, |ui| {
                for name in ["#", "Recording", "Length", "Offset", "Level", "Plays", "Gap", ""] {
                    ui.label(weak(name));
                }
                ui.end_row();
                for (k, c) in self.params.chain.iter().enumerate() {
                    let on = self.chain.selected == Some(k);
                    let name = os::base_name(&c.path).to_str_lossy().into_owned();
                    let name = elided(&name, name_width, |t| text_width(ui, t));
                    let (text, tip) = match loaded.get(k) {
                        Some(Err(e)) => (egui::RichText::new(name).color(ERROR), format!("{}\n{e}", c.path)),
                        _ => (name.into(), c.path.to_string()),
                    };
                    let number = ui.selectable_label(on, (k + 1).to_string()).clicked();
                    if ui.selectable_label(on, text).on_hover_text(tip).clicked() || number {
                        self.chain.selected = if on { None } else { Some(k) };
                    }
                    match loaded.get(k) {
                        Some(Ok(l)) => ui.label(fmt_si(l.seconds, "s", 3)),
                        _ => ui.label(weak("-")),
                    };
                    ui.label(fmt_si(c.offset, "Hz", 4));
                    if c.keep_level {
                        ui.label(weak("as rec."));
                    } else {
                        ui.label(format!("{:.1} dBFS", c.amp_db));
                    }
                    ui.label(c.repeats.to_string());
                    ui.label(if c.gap_after > 0.0 { fmt_si(c.gap_after, "s", 3) } else { "0".into() });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let small = |text| egui::Button::new(text).small();
                        if ui.add_enabled(k > 0, small("^")).on_hover_text("Earlier").clicked() {
                            change = Some(Change::Swap(k - 1));
                        }
                        if ui.add_enabled(k + 1 < count, small("v")).on_hover_text("Later").clicked() {
                            change = Some(Change::Swap(k));
                        }
                        if ui.add(small("x")).on_hover_text("Remove from the chain").clicked() {
                            change = Some(Change::Remove(k));
                        }
                    });
                    ui.end_row();
                }
            });
        });
        change
    }

    fn chain_rows(&mut self, ui: &mut Ui, a: &mut Around) {
        let tip = "A SigMF (.sigmf-meta / .sigmf-data) or raw IQ file. Enter or Add reads its metadata.\n\
                   The first recording also sets the generator's rate and center frequency.";
        let mut more = Vec::new();
        let add = row(ui, "Add", tip, |ui| {
            let last = self.params.chain.last().map_or(self.file.start_path(""), |c| c.path.clone());
            let start = if self.chain.add.is_empty() { last } else { self.chain.add.as_str().into() };
            path_field(ui, &mut self.chain.add, ("Add", ""), a.dialogs, || {
                more = dialogs::open_files(&start);
                more.pop()
            })
        });
        if add {
            more.push(std::mem::take(&mut self.chain.add).into());
            for path in more {
                self.add_to_chain(&path, None, a);
            }
        }
        let last = self.file.last.clone();
        if !last.is_empty() || a.viewer_file() {
            row(ui, "", "", |ui| {
                if !last.is_empty() && ui.small_button("Last generated").on_hover_text(last.to_string()).clicked() {
                    self.add_to_chain(&last, None, a);
                }
                if !a.viewer_file() {
                    return;
                }
                let path = a.v.path().to_owned();
                let tip = "Add the file open in the main window, read with the viewer's format and rate";
                if ui.small_button("Viewer's file").on_hover_text(tip).clicked() {
                    self.add_to_chain(&path, Some(false), a);
                }
                let tip = "Add the part of the viewer's file between its time markers (T)";
                if ui.small_button("Viewer's markers").on_hover_text(tip).clicked() {
                    self.add_to_chain(&path, Some(true), a);
                }
            });
        }
        let p = &mut self.params;
        let tip = "Play the chain until the output stops, or this many times. A transmitter stops by itself after \
                   the last pass.";
        row(ui, "Loop", tip, |ui| {
            if ui.radio(p.chain_loops == 0, "Forever").clicked() {
                p.chain_loops = 0;
            }
            if ui.radio(p.chain_loops > 0, "Times").clicked() && p.chain_loops == 0 {
                p.chain_loops = 3;
            }
            if p.chain_loops > 0 {
                let n = DragValue::new(&mut p.chain_loops).range(1..=i32::MAX).speed(0.1);
                ui.add(n.update_while_editing(false));
            }
        });
        row(ui, "Start delay", "Silence before the first pass", |ui| {
            si(ui, "chain delay", &mut p.start_delay, "s", FIELD)
        });
        let tip = "Save the chain (recordings, settings, loop count, rate and center) to a .wvtchain.json\n\
                   file, or load one. Recordings next to the chain file are stored relative to it.";
        let load = row(ui, "Chain file", tip, |ui| {
            let start = self.file.start_path(&self.chain.file);
            let hint = "~/caps/my.wvtchain.json";
            path_field(ui, &mut self.chain.file, ("Load", hint), a.dialogs, || dialogs::open_file(&start))
        });
        if load {
            self.load_chain(a);
        }
        row(ui, "", "", |ui| {
            // Without a path, Save asks for one.
            let ask = self.chain.file.trim().is_empty();
            let can = !self.params.chain.is_empty() && (!ask || a.dialogs);
            let r = ui.add_enabled(can, egui::Button::new(if ask { "Save chain..." } else { "Save chain" }));
            if !r.on_disabled_hover_text("Add recordings, and type a path").clicked() {
                return;
            }
            if ask {
                let start = os::join(os::dir_name(&self.file.start_path("")), "my.wvtchain.json");
                let Some(path) = dialogs::save_file(&start) else { return };
                self.chain.file = path.to_string();
            }
            self.save_chain();
        });
    }

    pub(super) fn load_chain(&mut self, a: &Around) {
        let path = self.chain.file.trim().to_string();
        let mut q = self.params.clone();
        if let Err(e) = chain::load(path.as_bytes(), &mut q) {
            self.chain.note = (e, true);
            return;
        }
        if self.tx.on() {
            q.fc = self.params.fc;
        }
        let rate = if self.rate_locked(a) { self.params.rate } else { q.rate };
        let old = std::mem::replace(&mut self.params, WaveformParams { rate, ..q });
        if old.rate != rate {
            self.set_rate(rate, a);
        }
        self.chain.selected = None;
        let name = os::base_name(path.as_bytes()).to_str_lossy();
        self.chain.note = (format!("Loaded {} recordings from {name}", self.params.chain.len()), false);
    }
    fn save_chain(&mut self) {
        let mut path = self.chain.file.trim().to_string();
        if !path.contains(".json") {
            path += ".wvtchain.json";
        }
        self.chain.note = match chain::save(path.as_bytes(), &self.params) {
            Ok(()) => (format!("Saved {path}"), false),
            Err(e) => (e, true),
        };
        if !self.chain.note.1 {
            self.chain.file = path;
        }
    }
    #[cfg(test)]
    pub(super) fn save_chain_as(&mut self, path: &str) -> Note {
        self.chain.file = path.into();
        self.save_chain();
        self.chain.note.clone()
    }
}

fn item_form(ui: &mut Ui, c: &mut ChainItem, rate: f64, loaded: Option<&Result<Loaded, String>>) {
    form(ui, "chain item", |ui| {
        row(ui, "Format", "Sample format of the recording", |ui| format_field(ui, "item format", &mut c.fp));
        let tip = "The recording's sample rate. If it differs from the output rate, the recording is resampled.";
        row(ui, "File rate", tip, |ui| {
            let mut now = if c.file_rate > 0.0 { c.file_rate } else { rate };
            if si(ui, "item rate", &mut now, "Sps", FIELD) && now > 0.0 {
                c.file_rate = now;
            }
        });
        let tip = "Start and length of the part to play, in the recording's time. Length 0 = to the end.";
        row(ui, "Segment", tip, |ui| {
            si(ui, "item start", &mut c.start, "s", HALF);
            si(ui, "item length", &mut c.len, "s", HALF);
        });
        let tip = "Where the recording's 0 Hz lands, from the center frequency. Adding a recording puts it at \
                   its recorded frequency when that is inside the band.";
        row(ui, "Offset", tip, |ui| si(ui, "item offset", &mut c.offset, "Hz", FIELD));
        let tip = "As recorded: play the samples as they are. Otherwise the recording's peak plays at this level.";
        row(ui, "Level", tip, |ui| {
            ui.checkbox(&mut c.keep_level, "As recorded");
            ui.add_enabled_ui(!c.keep_level, |ui| value(ui, &mut c.amp_db, -300.0..=100.0, 0.1, " dBFS"));
        });
        row(ui, "Plays", "How many times in a row it plays, each followed by the gap", |ui| {
            let n = DragValue::new(&mut c.repeats).range(1..=i32::MAX).speed(0.1);
            ui.add(n.update_while_editing(false));
        });
        row(ui, "Gap after", "Silence after each play", |ui| si(ui, "item gap", &mut c.gap_after, "s", FIELD));
    });
    match loaded {
        None => {}
        Some(Err(e)) => drop(ui.colored_label(ERROR, e)),
        Some(Ok(l)) => {
            let (part, all) = (fmt_si(l.seconds, "s", 4), fmt_si(l.file_seconds, "s", 4));
            ui.label(weak(format!("{part} of {all}, recorded peak {:.1} dBFS", l.peak_db)));
            if l.out_peak_db > 0.0 {
                let text = format!("Plays up to {:+.1} dBFS: lower its level to avoid clipping", l.out_peak_db);
                ui.colored_label(WARN, text);
            }
        }
    }
}

/// One pass: the envelope, with each play shaded and numbered.
pub(super) fn draw_pass(ui: &mut Ui, r: &Preview) {
    let Some(x) = View::fit(r.t.iter().copied()) else { return };
    // From 0, so that the levels compare.
    let top = r.mag.iter().copied().fold(1e-3, f64::max) * 1.15;
    let format = Format::Si { unit: "s", offset: 0.0 };
    small_plot(ui, "pass", vec![("|x| (peak)", ENVELOPE)], (x, format), (View::new(0.0, top), ""), |p| {
        let rate = r.req.p.rate;
        let areas = r.plays.iter().take(MOST_SHOWN).map(|e| {
            let time = View::new(e.start as f64 / rate, (e.start + e.len) as f64 / rate);
            (e.item.map_or(0, |i| i.0), p.area(time, p.y_view()))
        });
        let areas: Vec<_> = areas.collect();
        for (item, area) in &areas {
            let (r, g, b) = SHADES[item % SHADES.len()];
            p.painter().rect_filled(*area, 0.0, Color32::from_rgba_unmultiplied(r, g, b, 48));
        }
        p.line(&r.t, &r.mag, ENVELOPE);
        let font = TextStyle::Body.resolve(p.ui.style());
        for (item, area) in areas.iter().filter(|a| a.1.width() >= em(p.ui)) {
            let at = pos2(area.left(), area.top()) + vec2(3.0, 2.0);
            p.painter().text(at, Align2::LEFT_TOP, item + 1, font.clone(), Color32::from_gray(235));
        }
    });
}
