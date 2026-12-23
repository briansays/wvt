//! The tabs with a map: the cyclostationary analysis, the Range-Doppler map and the detection.
use egui::{Button, Modal, Stroke, StrokeKind};
use wvt_common::{log_error, log_info};
use wvt_dsp::analysis::{detect_region, CycloRes, RangeDopplerRes};
use wvt_dsp::detect::{self, DetectRes, Detection};
use wvt_io::session::Bookmark;
use wvt_io::sigmf_annotate::{meta_path, replace_annotations};
use wvt_io::snapshot::SnapPlot;

use super::table::table;
use super::*;
use crate::ui::fields::number as number_field;
use crate::ui::pictures::pointer_note;

impl Analysis {
    pub(super) fn cyclo(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &Viewer, snapshots: &mut Snapshots) {
        let (p, look) = (&mut self.req.cyclo, &mut self.look);
        ui.horizontal(|ui| {
            ui.label("Channels");
            let mut np = if [32, 128, 256].contains(&p.np) { p.np } else { 64 };
            let all = [32, 64, 128, 256].map(|n: i64| (n, n.to_string()));
            let list = ui.scope(|ui| choose(ui, "channels", &mut np, 6.0, all));
            if list.inner {
                p.np = np;
            }
            list.response.on_hover_text(
                "The FFT size of the channelizer: the frequency resolution is the rate / this.\n\
                 Large values are slower (the time goes up as its square).",
            );
            label(ui, "Max blocks", width(ui, 7.0));
            let sizes: [i64; 7] = std::array::from_fn(|k| 64 << k);
            let mut blocks = sizes.into_iter().find(|n| *n >= p.max_p).unwrap_or(4096);
            let list = ui.scope(|ui| choose(ui, "blocks", &mut blocks, 7.0, sizes.map(|n| (n, n.to_string()))));
            if list.inner {
                p.max_p = blocks;
            }
            list.response.on_hover_text(
                "The most channelizer blocks: the cycle frequency resolution is the rate / (blocks x channels / 4).",
            );
            label(ui, "Range", width(ui, 6.0));
            if let Some(db) = si_field(ui, "range", look.cyclo_range, "dB", 6.0, "") {
                look.cyclo_range = db.clamp(5.0, 120.0);
            }
        });
        let Some((r, Ok(Output::Cyclo(c)))) = r.map(|r| (r, &r.out)) else { return };
        let peak = |p: &wvt_dsp::analysis::Peak| format!("  {} ({:.1} dB)", fmt_si(p.x, "Hz", 6), p.v);
        ui.label(format!("Strongest cycle frequencies:{}", c.peaks.iter().take(5).map(peak).collect::<String>()));
        ui.label(weak(format!(
            "{} channels, {} blocks of {}, {} samples. A symbol rate shows as a line at that cycle frequency.",
            c.np,
            c.p,
            c.l,
            fmt_si(c.samples as f64, "", 4)
        )));
        self.cyclo_plots(ui, r.rate, c, v.colormap, snapshots);
    }

    /// The map over the profile, with one alpha axis for both.
    fn cyclo_plots(&mut self, ui: &mut Ui, rate: f64, c: &CycloRes, map: usize, snapshots: &mut Snapshots) {
        let (room, gap, low) = (ui.available_size(), ui.spacing().item_spacing.y, -self.look.cyclo_range);
        let (alpha, freq) = (View::new(-rate, rate), View::new(-rate / 2.0, rate / 2.0));
        let tab = &mut self.tabs[AnaKind::Cyclo as usize];
        tab.fit_to(alpha, freq);
        let size = vec2(room.x, ((room.y - gap) * 0.6).floor());
        let least = rate * 1e-6;
        let name = "Cycle frequency (alpha)";
        let options = Options { size, legend: vec![("Spectral correlation", A)], ..Default::default() };
        let picture = &mut self.map;
        plot(
            ui,
            "scd",
            options,
            over(&mut tab.x, alpha, least, HZ, name),
            over(&mut tab.y, freq, least, HZ, "Frequency"),
            |p| {
                picture.levels(p, &c.image, (alpha, freq), true, (low as f32, 0.0), map);
                snapshots.note_plot(SnapPlot::Analysis, p, None);
            },
        );
        let size = vec2(room.x, room.y - size.y - gap);
        let legend = vec![("The largest value at each alpha", A), ("Peaks", B)];
        let mut db = View::new(low, 3.0);
        let options = Options { size, legend, ..Default::default() };
        plot(
            ui,
            "profile",
            options,
            over(&mut tab.x, alpha, least, HZ, name),
            whole(&mut db, Format::Plain, "dB"),
            |p| {
                p.line(&c.alpha, &c.profile_db, A);
                let (x, y): (Vec<f64>, Vec<f64>) = c.peaks.iter().map(|q| (q.x, q.v)).unzip();
                p.dots(&x, &y, 5.0, B);
            },
        );
    }

    pub(super) fn range_doppler(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &Viewer, snapshots: &mut Snapshots) {
        let (p, look) = (&mut self.req.rdop, &mut self.look);
        ui.horizontal_wrapped(|ui| {
            ui.label("Reference");
            let all = [(RdRef::Mean, "Mean of the pulses"), (RdRef::Pulse, "One pulse"), (RdRef::Template, "Template")];
            let all = all.map(|(r, n)| (r, n.to_string()));
            ui.scope(|ui| choose(ui, "reference", &mut p.reference, 18.0, all)).response.on_hover_text(
                "The pulse of the matched filter:\n\
                 Mean of the pulses: the pulses used, each turned to the phase of the first.\n\
                 One pulse: the pulse in the box (0 is the first pulse used).\n\
                 Template: the template of the Correlation tab (the time markers or a bookmark).",
            );
            if p.reference == RdRef::Pulse {
                number_field(ui, &mut p.ref_pulse, 0..=4095, 0.1);
            }
            label(ui, "Pulses", width(ui, 6.0));
            ui.scope(|ui| number_field(ui, &mut p.pulses, 4..=4096, 1.0)).response.on_hover_text(
                "The pulses of the coherent interval: the first of the region (4 to 4096).\n\
                 More pulses give a finer Doppler resolution (the PRF divided by the pulses).",
            );
            label(ui, "Pulses within", width(ui, 6.0));
            let tip = "The pulses used are those within this level of the strongest pulse: the direct pulses,\n\
                       not the echoes. The pulse detection uses the settings of the Pulses tab.";
            if let Some(db) = si_field(ui, "within", p.pulse_db, "dB", 6.0, tip) {
                p.pulse_db = db.clamp(0.0, 200.0);
            }
        });
        ui.horizontal_wrapped(|ui| {
            let windows = || WindowType::ALL.map(|w| (w, w.name().to_string()));
            ui.label("Range window");
            let tip = "On the reference: lower range sidelobes, and a wider peak";
            ui.scope(|ui| choose(ui, "range window", &mut p.range_window, 15.0, windows())).response.on_hover_text(tip);
            label(ui, "Doppler window", width(ui, 15.0));
            choose(ui, "doppler window", &mut p.doppler_window, 15.0, windows());
            ui.checkbox(&mut p.remove_zero, "Remove zero Doppler").on_hover_text(
                "Subtract the mean over the pulses at each delay: this removes the direct signal\n\
                 and the echoes that do not move.",
            );
        });
        ui.horizontal_wrapped(|ui| {
            let tip = "The delays after each pulse. Empty: up to the PRI less the length of the reference.";
            ui.label("Delays");
            optional(ui, "least delay", &mut p.delays.0, "s", 8.0, "0", tip);
            ui.label("to");
            optional(ui, "most delay", &mut p.delays.1, "s", 8.0, "PRI", tip);
            label(ui, "Range", width(ui, 6.0));
            let tip = "The colors, and the points in the list: down to the strongest cell less this";
            if let Some(db) = si_field(ui, "range", p.range_db, "dB", 6.0, tip) {
                p.range_db = db.clamp(3.0, 200.0);
            }
            let units = ui.checkbox(&mut look.meters, "Meters and m/s").on_hover_text(
                "Range = c delay / 2 and speed = c Doppler / (2 fc), for a monostatic radar.\n\
                 A positive speed is toward the radar. fc is the center of the channel.",
            );
            // The axes get other numbers.
            self.tabs[AnaKind::RangeDoppler as usize].fit |= units.changed();
        });
        let Some((r, Ok(Output::RangeDoppler(d)))) = r.map(|r| (r, &r.out)) else { return };
        let meters = look.meters && d.fc.is_some();
        let (x_unit, y_unit) = if meters { ("m/s", "m") } else { ("Hz", "s") };
        let (speed, range) = if meters { (d.speed_of(1.0), d.range_of(1.0)) } else { (1.0, 1.0) };
        ui.horizontal(|ui| {
            ui.label(format!(
                "{} pulses, PRI {} (PRF {}), reference {}. Unambiguous: {}, +/- {}. Doppler resolution {}",
                d.pulses,
                fmt_si(d.pri, "s", 6),
                fmt_si(d.prf, "Hz", 6),
                fmt_si(d.ref_len, "s", 4),
                fmt_si(d.pri * range, y_unit, 4),
                fmt_si(d.prf / 2.0 * speed, x_unit, 4),
                fmt_si(d.prf / d.pulses as f64, "Hz", 4)
            ));
            if d.weaker > 0 {
                ui.label(weak(format!("({} weaker pulses not used)", d.weaker))).on_hover_text(
                    "The pulse detection found them, but they are more than Pulses within under the strongest\n\
                     pulse: echoes, or a pulse train that changes its level.",
                );
            }
        });
        if !d.warn.is_empty() {
            ui.colored_label(WARN, &d.warn);
        }
        let room = ui.available_size();
        ui.horizontal_top(|ui| {
            let list = (room.x * 0.35).min(em(ui) * 24.0).floor();
            let size = vec2(room.x - list - ui.spacing().item_spacing.x, room.y);
            let points: Vec<(f64, f64)> = d.points.iter().map(|q| (q.doppler_hz * speed, q.delay_s * range)).collect();
            let units = ((x_unit, speed), (y_unit, range));
            self.doppler_map(ui, size, d, &points, units, r.req.rdop.range_db, v.colormap, snapshots);
            ui.vertical(|ui| {
                ui.label(format!("{} points", points.len())).on_hover_text(
                    "The cells over their neighbors, 12 dB over the median cell and within the range of the\n\
                     strongest, the strongest first. 0 dB is an echo of the size of the reference.",
                );
                let names = if meters { ["Range", "Speed", "Level"] } else { ["Delay", "Doppler", "Level"] };
                let cell = |row: usize, column: usize| match column {
                    0 => fmt_si(points[row].1, y_unit, 5),
                    1 => fmt_si(points[row].0, x_unit, 5),
                    _ => format!("{:.1} dB", d.points[row].db),
                };
                let size = ui.available_size();
                if let Some((k, _)) = table(ui, "points", size, &names, points.len(), self.echo, cell) {
                    self.echo = Some(k).filter(|_| self.echo != Some(k));
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn doppler_map(
        &mut self,
        ui: &mut Ui,
        size: egui::Vec2,
        d: &RangeDopplerRes,
        points: &[(f64, f64)],
        ((x_unit, speed), (y_unit, range)): ((&'static str, f64), (&'static str, f64)),
        range_db: f64,
        map: usize,
        snapshots: &mut Snapshots,
    ) {
        let x = View::new(-d.prf / 2.0 * speed, d.prf / 2.0 * speed);
        let y = View::new(d.delays.0 * range, d.delays.1 * range);
        let tab = &mut self.tabs[AnaKind::RangeDoppler as usize];
        tab.fit_to(x, y);
        let names = if x_unit == "Hz" { ("Doppler", "Delay") } else { ("Speed (toward the radar)", "Range") };
        let (x_axis, y_axis) = (
            over(&mut tab.x, x, x.span() * 1e-5, Format::Si { unit: x_unit, offset: 0.0 }, names.0),
            over(&mut tab.y, y, y.span() * 1e-5, Format::Si { unit: y_unit, offset: 0.0 }, names.1),
        );
        let (picture, echo) = (&mut self.map, self.echo);
        plot(ui, "range doppler", Options { size, ..Default::default() }, x_axis, y_axis, |p| {
            let colors = ((d.peak_db - range_db) as f32, d.peak_db as f32);
            picture.levels(p, &d.image, (x, y), false, colors, map);
            for (k, at) in points.iter().enumerate() {
                let ring = if echo == Some(k) { (10.0, Stroke::new(2.5, WARN)) } else { (6.0, Stroke::new(1.5, C)) };
                p.painter().circle_stroke(p.at(at.0, at.1), ring.0, ring.1);
            }
            if let Some((a, b)) = p.pointer {
                let part = |v: f64, all: View, n: usize| {
                    let k = ((v - all.min) / all.span() * n as f64).floor();
                    (k >= 0.0 && k < n as f64).then_some(k as usize)
                };
                if let (Some(c), Some(k)) = (part(a, x, d.image.w), part(b, y, d.image.h)) {
                    let db = d.image.px[k * d.image.w + c];
                    let text = format!("{}, {}: {db:.1} dB", fmt_si(a, x_unit, 5), fmt_si(b, y_unit, 5));
                    pointer_note(p, "map", &text);
                }
            }
            snapshots.note_plot(SnapPlot::Analysis, p, None);
        });
    }

    // --- the detection ------------------------------------------------------
    pub(super) fn detection(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &mut Viewer, snapshots: &mut Snapshots) {
        let p = &mut self.req.detect;
        ui.horizontal_wrapped(|ui| {
            let mut n = p.nfft as i64;
            let tip = "The frequency resolution is the rate / this (up to 65536)";
            ui.scope(|ui| fft_size(ui, &mut n)).response.on_hover_text(tip);
            p.nfft = n.clamp(1, 1 << 16) as usize;
            fft_window(ui, &mut p.window);
            label(ui, "Time resolution", width(ui, 9.0));
            let tip = "The time of one row of the spectrogram. Empty: the region in up to 2048 rows,\n\
                       with at least 4 FFTs in each row when the region is long enough";
            optional(ui, "resolution", &mut p.resolution_s, "s", 9.0, "auto", tip);
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut p.auto_threshold, "Auto threshold").on_hover_text(
                "On: the threshold is the value at the right over the noise floor.\n\
                 Off: the threshold is the value at the right, in dBFS in one bin.",
            );
            let name = if p.auto_threshold { "Over the noise" } else { "Threshold" };
            label(ui, name, width(ui, 7.0));
            p.threshold_db = si_field(ui, "threshold", p.threshold_db, "dB", 7.0, "").unwrap_or(p.threshold_db);
            label(ui, "Join gaps", width(ui, 8.0) * 2.0);
            let tip = "Parts of a signal that are this close in time and in frequency are one signal";
            optional(ui, "gap time", &mut p.gap_s, "s", 8.0, "2 rows", tip);
            optional(ui, "gap band", &mut p.gap_hz, "Hz", 8.0, "3 bins", tip);
            label(ui, "Min BW", width(ui, 8.0));
            optional(ui, "min bw", &mut p.min_bw_hz, "Hz", 8.0, "none", "");
            label(ui, "Min duration", width(ui, 8.0));
            optional(ui, "min duration", &mut p.min_dur_s, "s", 8.0, "none", "");
        });
        let Some((r, Ok(Output::Detect(d)))) = r.map(|r| (r, &r.out)) else { return };
        ui.label(format!(
            "{} signals{}.  Noise {}, threshold {}.  Rows of {} ({} FFTs), RBW {}",
            d.signals.len(),
            if d.truncated { " (the first only)" } else { "" },
            number(d.noise_db, 2, "dBFS/bin"),
            number(d.threshold_db, 2, "dBFS/bin"),
            fmt_si(d.row_s, "s", 4),
            d.layout.ffts_per_row,
            fmt_si(d.rbw_hz, "Hz", 4)
        ));
        self.stale_note(ui, "This list is for the region and channel before you selected a signal.");
        self.detect_buttons(ui, r, d, v);

        let room = ui.available_size();
        let mut clicked = None;
        ui.horizontal_top(|ui| {
            let cell = |row: usize, column: usize| {
                let u = &d.signals[row];
                match column {
                    0 => (row + 1).to_string(),
                    1 => fmt_si(u.t0, "s", 7),
                    2 => fmt_si(u.duration(), "s", 4),
                    3 => fmt_si(u.f_center, "Hz", 8),
                    4 => fmt_si(u.bw(), "Hz", 4),
                    5 => number(u.power_db, 2, "dBFS"),
                    _ => number(u.snr_db, 2, "dB"),
                }
            };
            let columns = ["#", "Start", "Duration", "Center", "Bandwidth", "Power", "SNR"];
            let size = vec2((room.x * 0.45).floor(), room.y);
            clicked = table(ui, "signals", size, &columns, d.signals.len(), self.signal, cell);
            let on_map = self.detect_map(ui, r, d, v.colormap, snapshots);
            clicked = clicked.or(on_map.map(|k| (k, false)));
        });
        if let Some((k, twice)) = clicked {
            self.select_signal(k, d, v);
            if twice {
                self.tune(r, d, k, v);
            }
        }
    }

    fn select_signal(&mut self, k: usize, d: &DetectRes, v: &mut Viewer) {
        let u = &d.signals[k];
        (self.signal, self.hold.signals) = (Some(k), true);
        let margin = (0.1 * u.duration()).max(d.row_s);
        v.set_view(u.t0 - margin, u.t1 + margin);
    }
    /// The channel of the viewer on a signal.
    fn tune(&mut self, r: &AnaRes, d: &DetectRes, k: usize, v: &mut Viewer) {
        let u = &d.signals[k];
        self.hold.signals = true;
        if let Some(c) = detect_region(&r.req.reg, d, u, AnaKind::Detect, v.seg).chan {
            v.set_channel(c.offset, c.bw);
            v.status = format!("Channel set to {}, {} wide", fmt_si(u.f_center, "Hz", 9), fmt_si(c.bw, "Hz", 4));
        }
    }
    /// Another tab on a signal alone: its time goes to the time markers, so that it shows in the
    /// viewer and can be changed there, and its band to the channel.
    fn analyze_signal(&mut self, r: &AnaRes, d: &DetectRes, k: usize, kind: AnaKind, v: &mut Viewer) {
        let g = detect_region(&r.req.reg, d, &d.signals[k], kind, v.seg);
        self.select_signal(k, d, v);
        self.tune(r, d, k, v);
        v.show_time_markers = true;
        v.time_markers = [g.s0 as f64 / v.fs, g.s1 as f64 / v.fs];
        (self.region, self.use_channel, self.tab) = (Region::Markers, true, kind);
        v.status = format!("{} of signal {}: the time markers and the channel are on it", kind.label(), k + 1);
    }

    fn detect_buttons(&mut self, ui: &mut Ui, r: &AnaRes, d: &DetectRes, v: &mut Viewer) {
        let selected = self.signal.filter(|k| *k < d.signals.len());
        let meta = r.req.reg.src.file.as_ref().and_then(|f| meta_path(f.path()));
        ui.horizontal_wrapped(|ui| {
            let tip = "Set the viewer's channel filter to the selected signal (its bandwidth + 20 %).\n\
                       The other tabs then analyze that signal alone. Double-click a row to do the same.";
            let on = selected.is_some();
            if ui.add_enabled(on, Button::new("Tune channel")).on_hover_text(tip).clicked() {
                self.tune(r, d, selected.unwrap_or(0), v);
            }
            ui.label("Analyze");
            for kind in [AnaKind::Pulses, AnaKind::Symbols, AnaKind::Demod] {
                let tip = "Analyze the selected signal alone on this tab: puts the time markers on its time\n\
                           and the channel filter on its band. The list stays on the Detection tab.";
                if ui.add_enabled(on, Button::new(kind.label())).on_hover_text(tip).clicked() {
                    self.analyze_signal(r, d, selected.unwrap_or(0), kind, v);
                }
            }
            ui.add_enabled_ui(!d.signals.is_empty(), |ui| {
                let tip = "A bookmark for the time of each signal (the first 1000)";
                if ui.button("Add as bookmarks").on_hover_text(tip).clicked() {
                    signal_bookmarks(&d.signals, v);
                }
                if ui.button("Copy table").on_hover_text("All the signals as CSV text").clicked() {
                    ui.copy_text(r.report());
                }
                let tip = match meta {
                    Some(_) => {
                        "Write the signals into the recording's .sigmf-meta as SigMF annotations.\n\
                         The viewer shows them, also when you open the recording again."
                    }
                    None => "Only for a SigMF recording (.sigmf-meta)",
                };
                let save = ui.add_enabled(meta.is_some(), Button::new("Save as annotations"));
                self.annotate |= save.on_hover_text(tip).on_disabled_hover_text(tip).clicked();
            });
            ui.label(weak("Click a signal to show it."));
        });
        let Some(meta) = meta.filter(|_| self.annotate) else {
            self.annotate = false;
            return;
        };
        let answer = Modal::new(egui::Id::unique("save annotations")).show(ui.ctx(), |ui| {
            ui.label(format!("Write {} signals as annotations into", d.signals.len()));
            ui.label(meta.to_string());
            ui.label(weak("The signals that wvt saved there before are replaced. Other annotations stay."));
            ui.add_space(6.0);
            ui.horizontal(|ui| (ui.button("Save").clicked(), ui.button("Cancel").clicked())).inner
        });
        let (save, cancel) = answer.inner;
        self.annotate = !(save || cancel || answer.should_close());
        if save {
            save_annotations(meta.as_ref(), d, r.req.reg.src.fs, v);
        }
    }

    /// The signal that was clicked.
    fn detect_map(
        &mut self,
        ui: &mut Ui,
        r: &AnaRes,
        d: &DetectRes,
        map: usize,
        snapshots: &mut Snapshots,
    ) -> Option<usize> {
        let (time, freq) = (View::new(d.time.0, d.time.1), View::new(d.freq.0, d.freq.1));
        let tab = &mut self.tabs[AnaKind::Detect as usize];
        tab.fit_to(time, freq);
        let (x, y) = (
            over(&mut tab.x, time, time.span() * 1e-6, SECONDS, "Time"),
            over(&mut tab.y, freq, freq.span() * 1e-6, HZ, "Frequency"),
        );
        let (picture, selected) = (&mut self.map, self.signal);
        let mut clicked = None;
        plot(ui, "detection", Options { size: ui.available_size(), ..Default::default() }, x, y, |p| {
            picture.levels(p, &d.image, (time, freq), true, d.display, map);
            if r.req.reg.chan.is_some() {
                p.hline(d.search.0, Color32::from_white_alpha(89));
                p.hline(d.search.1, Color32::from_white_alpha(89));
            }
            let shown = &d.signals[..d.signals.len().min(5000)];
            let seen = p.x_view();
            for (k, u) in shown.iter().enumerate().filter(|(_, u)| u.t1 >= seen.min && u.t0 <= seen.max) {
                let area = p.area(View::new(u.t0, u.t1), View::new(u.f_lo, u.f_hi));
                let area = egui::Rect::from_center_size(area.center(), area.size().max(egui::Vec2::splat(2.0)));
                let on = selected == Some(k);
                let line = if on { Stroke::new(2.5, CURSOR) } else { Stroke::new(1.0, Color32::from_white_alpha(204)) };
                p.painter().rect_stroke(area, 0.0, line, StrokeKind::Middle);
            }
            // The smallest one there.
            if let Some((t, f, _)) = p.clicked {
                let under = |u: &Detection| (u.t0..=u.t1).contains(&t) && (u.f_lo..=u.f_hi).contains(&f);
                let size = |u: &Detection| u.duration() * u.bw();
                let all = shown.iter().enumerate().filter(|(_, u)| under(u));
                clicked = all.min_by(|a, b| size(a.1).total_cmp(&size(b.1))).map(|(k, _)| k);
            }
            snapshots.note_plot(SnapPlot::Analysis, p, None);
        });
        clicked
    }
}

fn signal_bookmarks(all: &[Detection], v: &mut Viewer) {
    let n = all.len().min(1000);
    for (k, u) in all[..n].iter().enumerate() {
        let name = format!("Signal {} @ {}", k + 1, fmt_si(u.f_center, "Hz", 7));
        v.bookmarks.push(Bookmark { name: name.into(), t0: u.t0, t1: u.t1 });
    }
    v.status = format!("Added {n} signal bookmarks{}", if all.len() > n { " (the first 1000)" } else { "" });
}

fn save_annotations(meta: &bstr::BStr, d: &DetectRes, rate: f64, v: &mut Viewer) {
    let add = detect::annotations(&d.signals, rate);
    match replace_annotations(meta, detect::GENERATOR.as_bytes(), &add) {
        Err(e) => {
            log_error!("analysis", "{e}");
            v.status = format!("Annotations not saved: {e}");
        }
        Ok(old) => {
            let n = add.len();
            log_info!("analysis", "{n} signals saved as annotations in {meta} ({old} replaced)");
            let replaced = if old > 0 { format!(" (replaced {old})") } else { String::new() };
            v.status = format!("Saved {n} signals as annotations in {meta}{replaced}");
            v.reload_annotations(meta);
        }
    }
}
