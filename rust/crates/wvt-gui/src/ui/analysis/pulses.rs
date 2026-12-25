//! The tabs for the times in a signal: the pulses, and the correlation.
use wvt_dsp::analysis::{AutocorrRes, Peak, SearchRes};
use wvt_io::session::Bookmark;
use wvt_io::snapshot::SnapPlot;

use super::super::table::table;
use super::*;

/// The most bookmarks from one button.
const BOOKMARKS: usize = 1000;

/// Bookmarks for the first of `all`, each with its time and its range. Says so in the status.
fn add_bookmarks(v: &mut Viewer, what: &str, all: impl ExactSizeIterator<Item = (f64, f64, f64)>) {
    let (n, more) = (all.len().min(BOOKMARKS), all.len() > BOOKMARKS);
    for (k, (at, t0, t1)) in all.take(BOOKMARKS).enumerate() {
        let name = format!("{what} {} @ {}", k + 1, fmt_si(at, "s", 6));
        v.bookmarks.push(Bookmark { name: name.into(), t0, t1 });
    }
    let first = if more { format!(" (the first {BOOKMARKS})") } else { String::new() };
    v.status = format!("Added {n} {} bookmarks{first}", what.to_lowercase());
}

impl Analysis {
    pub(super) fn pulses(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &mut Viewer, snapshots: &mut Snapshots) {
        let p = &mut self.req.pulse;
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut p.auto_threshold, "Auto threshold").on_hover_text(
                "On: the threshold is the value below over the noise floor.\n\
                 Off: the threshold is the value below, in dBFS.",
            );
            let name = if p.auto_threshold { "Over the noise" } else { "Threshold" };
            let field = |ui: &mut Ui, name: &str, v: &mut f64, unit: &str, chars: f32| {
                label(ui, name, width(ui, chars));
                *v = si_field(ui, name, *v, unit, chars, "").unwrap_or(*v);
            };
            field(ui, name, &mut p.threshold_db, "dB", 7.0);
            field(ui, "Hysteresis", &mut p.hysteresis_db, "dB", 6.0);
            field(ui, "Min width", &mut p.min_width_s, "s", 8.0);
            label(ui, "Smooth", width(ui, 5.0));
            let tip = "Moving average of the power, in samples, before the threshold";
            if let Some(n) = si_field(ui, "smooth", p.smooth as f64, "", 5.0, tip) {
                p.smooth = n.clamp(1.0, 65536.0) as usize;
            }
        });
        let Some((r, Ok(Output::Pulses(all)))) = r.map(|r| (r, &r.out)) else { return };
        if all.pulses.is_empty() {
            // Not "0 pulses ... mean PRI 0 s": zeros that read as a measurement.
            ui.label(format!("No pulses over the threshold ({}).", number(all.threshold_db, 2, "dBFS")));
            let what = if p.auto_threshold { "Over the noise" } else { "the threshold" };
            ui.label(weak(format!("Lower {what}, or select a region with pulses in it.")));
            return;
        }
        let groups = all.pri_groups.len();
        let kind = match groups {
            0 => String::new(),
            1 => ", fixed PRI".into(),
            2..=8 => format!(", {groups} PRIs (stagger)"),
            _ => ", varying PRI (jitter)".into(),
        };
        ui.label(format!(
            "{} pulses{}.  Noise {}, threshold {}.  Mean width {}, mean PRI {} (PRF {}), duty cycle {} %{kind}",
            all.pulses.len(),
            if all.truncated { " (the first only)" } else { "" },
            number(all.noise_db, 2, "dBFS"),
            number(all.threshold_db, 2, "dBFS"),
            fmt_si(all.mean_width, "s", 4),
            fmt_si(all.mean_pri, "s", 5),
            fmt_si(if all.mean_pri > 0.0 { 1.0 / all.mean_pri } else { 0.0 }, "Hz", 5),
            fmt_g(100.0 * all.duty, 3),
        ));
        if (2..=8).contains(&groups) {
            let list: Vec<String> = all.pri_groups.iter().map(|v| fmt_si(*v, "s", 5)).collect();
            ui.label(weak(format!("PRIs: {}", list.join(" "))));
        }
        ui.horizontal(|ui| {
            let tip = "A bookmark for each pulse (the first 1000), from a quarter width before it to a quarter width \
                       after it";
            if ui.button("Add as bookmarks").on_hover_text(tip).clicked() {
                let range = |u: &wvt_dsp::analysis::Pulse| (u.toa, u.toa - 0.25 * u.width, u.toa + 1.25 * u.width);
                add_bookmarks(v, "Pulse", all.pulses.iter().map(range));
            }
            if ui.button("Copy table").on_hover_text("All the pulses as CSV text").clicked() {
                ui.copy_text(r.report());
            }
            ui.label(weak("Click a pulse to show it in the viewer."));
        });

        let room = ui.available_size();
        ui.horizontal_top(|ui| {
            let columns = ["#", "TOA", "Width", "PRI", "Peak", "Frequency", "Chirp", "Rise", "Fall"];
            let time = |v: f64, digits| if v.is_finite() { fmt_si(v, "s", digits) } else { "-".into() };
            let cell = |row: usize, column: usize| {
                let u = &all.pulses[row];
                match column {
                    0 => (row + 1).to_string(),
                    1 => fmt_si(u.toa, "s", 8),
                    2 => fmt_si(u.width, "s", 4),
                    3 => time(u.pri, 5),
                    4 => number(u.peak_db, 2, "dBFS"),
                    5 => fmt_si(u.freq_hz, "Hz", 8),
                    6 => fmt_si(u.chirp, "Hz/s", 3),
                    7 => time(u.rise, 3),
                    _ => time(u.fall, 3),
                }
            };
            let size = vec2((room.x * 0.55).floor(), room.y);
            if let Some((k, _)) = table(ui, "pulses", size, &columns, all.pulses.len(), self.pulse, cell) {
                self.pulse = Some(k);
                let u = &all.pulses[k];
                v.set_view(u.toa - 0.5 * u.width, u.toa + 1.5 * u.width);
            }
            ui.vertical(|ui| {
                let size = vec2(ui.available_width(), ((room.y - ui.spacing().item_spacing.y) / 2.0).floor());
                let low = all.noise_db - 10.0;
                let rows: Vec<Vec<f64>> =
                    all.overlay_db.iter().map(|row| row.iter().map(|v| f64::from(*v).max(low)).collect()).collect();
                let unknown = View::new(0.0, 1.0);
                let x = View::fit(all.overlay_t.iter().copied()).unwrap_or(unknown);
                let y = View::fit(rows.iter().flatten().copied()).unwrap_or(unknown);
                let axes = ((x, SECONDS, "Time from the TOA"), (y, Format::Plain, "dBFS"));
                let legend = [("Pulses aligned on the leading edge", A)];
                fixed(ui, "overlay", size, &legend, axes, |p| {
                    for y in &rows {
                        p.line(&all.overlay_t, y, A.gamma_multiply(0.25));
                    }
                    // Over the others.
                    if let Some(y) = self.pulse.and_then(|k| rows.get(k)) {
                        p.line(&all.overlay_t, y, B);
                    }
                    snapshots.note_plot(SnapPlot::Analysis, p, None);
                });
                let (x, counts) = pri_counts(all.pulses.iter().map(|u| u.pri));
                let most = counts.iter().copied().fold(1.0, f64::max);
                let axes = ((x, SECONDS, "PRI"), (View::new(0.0, most * 1.04), Format::Plain, "Count"));
                fixed(ui, "pri", size, &[("PRI histogram", A)], axes, |p| {
                    p.bars(x, counts.iter().copied(), A.gamma_multiply(0.8));
                });
            });
        });
    }

    pub(super) fn correlation(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &mut Viewer, snapshots: &mut Snapshots) {
        let (p, look) = (&mut self.req.corr, &mut self.look);
        ui.horizontal(|ui| {
            ui.radio_value(&mut p.search, false, "Autocorrelation of the region").on_hover_text(
                "Shows how the region repeats: frame lengths, preambles, the PRI, the OFDM cyclic prefix",
            );
            let tip = "Finds each part of the file that looks like the template (normalized correlation)";
            ui.radio_value(&mut p.search, true, "Find a template").on_hover_text(tip);
        });
        if p.search {
            ui.horizontal_wrapped(|ui| {
                template_fields(ui, v, look);
                label(ui, "Look in", width(ui, 14.0));
                let all = [(false, "Whole segment".into()), (true, "View".into())];
                choose(ui, "look in", &mut look.search_view, 14.0, all);
                label(ui, "Threshold", width(ui, 6.0));
                let tip = "The normalized correlation of a hit: 1 = the same as the template";
                if let Some(t) = si_field(ui, "threshold", p.threshold, "", 6.0, tip) {
                    p.threshold = t.clamp(0.05, 1.0);
                }
            });
        }
        let Some(r) = r else { return };
        match &r.out {
            Ok(Output::Search(Err(e))) => drop(ui.colored_label(WARN, e)),
            Ok(Output::Search(Ok(s))) => hits(ui, r, s, v, snapshots),
            Ok(Output::Autocorrelation(a)) => lags(ui, a, snapshots),
            _ => {}
        }
    }
}

/// Where the template is.
pub(super) fn template_fields(ui: &mut Ui, v: &Viewer, look: &mut Look) {
    label(ui, "Template", width(ui, 14.0));
    let all = [(false, "Time markers".into()), (true, "Bookmark".into())];
    choose(ui, "template", &mut look.template_bookmark, 14.0, all);
    if look.template_bookmark {
        bookmark(ui, "template bookmark", v, &mut look.template);
    }
}

/// 100 bars from the smallest to the largest PRI.
fn pri_counts(all: impl Iterator<Item = f64>) -> (View, Vec<f64>) {
    let all: Vec<f64> = all.filter(|v| v.is_finite()).collect();
    let mut x = around(&all, 0.0);
    // All the same, but for the rounding: one bar in the middle.
    let least = (x.mid().abs() * 1e-6).max(1e-12);
    if x.span() < least {
        x = View::new(x.mid() - least * 50.5, x.mid() + least * 49.5);
    }
    let mut counts = vec![0.0; 100];
    for v in &all {
        counts[(((v - x.min) / x.span() * 100.0) as usize).min(99)] += 1.0;
    }
    (x, counts)
}

fn peaks_plot(
    ui: &mut Ui,
    size: egui::Vec2,
    (xs, ys): (&[f64], &[f64]),
    (x_name, y_name): (&str, &str),
    peaks: &[Peak],
    threshold: Option<f64>,
    snapshots: &mut Snapshots,
) {
    let x = View::fit(xs.iter().copied()).unwrap_or(View::new(0.0, 1.0));
    let axes = ((x, SECONDS, x_name), (View::new(0.0, 1.05), Format::Plain, y_name));
    fixed(ui, "correlation", size, &[], axes, |p| {
        p.line(xs, ys, A);
        if let Some(t) = threshold {
            p.hline(t, B);
        }
        let (px, py): (Vec<f64>, Vec<f64>) = peaks.iter().map(|q| (q.x, q.v)).unzip();
        p.dots(&px, &py, 5.0, B);
        snapshots.note_plot(SnapPlot::Analysis, p, None);
    });
}
fn peaks_table(ui: &mut Ui, height: f32, names: (&'static str, &'static str), peaks: &[Peak]) -> Option<usize> {
    let columns = [names.0, names.1];
    let cell = |row: usize, column: usize| match column {
        0 => fmt_si(peaks[row].x, "s", 7),
        _ => format!("{:.3}", peaks[row].v),
    };
    table(ui, "peaks", vec2(ui.available_width(), height), &columns, peaks.len(), None, cell).map(|(k, _)| k)
}

fn hits(ui: &mut Ui, r: &AnaRes, s: &SearchRes, v: &mut Viewer, snapshots: &mut Snapshots) {
    ui.horizontal(|ui| {
        let first = if s.truncated { " (the first only)" } else { "" };
        ui.label(format!("{} hits{first} for a template of {}", s.hits.len(), fmt_si(s.template_s, "s", 4)));
        ui.add_enabled_ui(!s.hits.is_empty(), |ui| {
            if ui.button("Add as bookmarks").clicked() {
                add_bookmarks(v, "Hit", s.hits.iter().map(|h| (h.x, h.x, h.x + s.template_s)));
            }
            if ui.button("Copy hits").clicked() {
                ui.copy_text(r.report());
            }
        });
    });
    let room = ui.available_size();
    ui.horizontal_top(|ui| {
        let (size, names) = (vec2((room.x * 0.65).floor(), room.y), ("Time", "Score"));
        peaks_plot(ui, size, (&s.t, &s.score), names, &s.hits, Some(r.req.corr.threshold), snapshots);
        if let Some(k) = peaks_table(ui, room.y, names, &s.hits) {
            v.set_view(s.hits[k].x - 0.25 * s.template_s, s.hits[k].x + 1.25 * s.template_s);
        }
    });
}
fn lags(ui: &mut Ui, a: &AutocorrRes, snapshots: &mut Snapshots) {
    let list: Vec<String> = a.peaks.iter().take(5).map(|p| format!("  {} ({:.3})", fmt_si(p.x, "s", 5), p.v)).collect();
    ui.label(format!("Strongest lags:{}", if list.is_empty() { " none".into() } else { list.concat() }));
    let room = ui.available_size();
    ui.horizontal_top(|ui| {
        let size = vec2((room.x * 0.72).floor(), room.y);
        peaks_plot(ui, size, (&a.lag, &a.r), ("Lag", "|R| / R(0)"), &a.peaks, None, snapshots);
        if let Some(k) = peaks_table(ui, room.y, ("Lag", "|R|"), &a.peaks) {
            ui.copy_text(fmt_si(a.peaks[k].x, "s", 9));
        }
    });
}
