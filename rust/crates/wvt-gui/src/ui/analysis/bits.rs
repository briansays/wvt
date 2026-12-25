//! The Demodulation tab: the bits as text or as a raster, and the error of each symbol.
use std::io::Write;
use std::ops::Range;

use egui::{Align, Layout, Rect, RichText, Stroke, StrokeKind, TextEdit};
use wvt_common::log_info;
use wvt_common::os;
use wvt_dsp::analysis::{bit_rows, find_bits, parse_bit_pattern, DemodMode, DigitalRes, SymbolError};
use wvt_io::snapshot::SnapPlot;

use super::*;
use crate::ui::fields::number as number_field;
use crate::ui::pictures::pointer_note;

/// The most bits as text.
const TEXT_BITS: usize = 200_000;
const MAX_ROW: i64 = 4096;
const ERRORS: [&str; 3] = ["EVM", "Magnitude error", "Phase error"];

/// How the bits are shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::ui) struct Writing {
    pub hex: bool,
    pub invert: bool,
    /// The first bit of each byte is its last one.
    pub lsb_first: bool,
}
impl Writing {
    fn line(self) -> usize {
        if self.hex {
            256
        } else {
            64
        }
    }
    /// Line `k` of the text, with the space or the line end that follows it.
    fn text(self, bits: &[u8], k: usize) -> String {
        let x = u8::from(self.invert);
        let from = k * self.line();
        let bits = &bits[from.min(bits.len())..bits.len().min(from + self.line())];
        let mut out = String::new();
        if self.hex {
            // Bits after the last one are 0.
            let bit = |i: usize| {
                let i = if self.lsb_first { i / 8 * 8 + 7 - i % 8 } else { i };
                bits.get(i).map_or(0, |b| u32::from(b ^ x))
            };
            for i in (0..bits.len()).step_by(4) {
                let v = (i..i + 4).fold(0, |v, i| v << 1 | bit(i));
                out.extend(char::from_digit(v, 16));
                match i {
                    252 => out.push('\n'),
                    _ if i % 32 == 28 => out.push(' '),
                    _ => {}
                }
            }
        } else {
            for (i, b) in bits.iter().enumerate() {
                out.push(char::from(b'0' + (b ^ x)));
                match i {
                    63 => out.push('\n'),
                    _ if i % 8 == 7 => out.push(' '),
                    _ => {}
                }
            }
        }
        out
    }
    fn lines(self, bits: &[u8]) -> usize {
        bits.len().min(TEXT_BITS).div_ceil(self.line())
    }
    pub fn all(self, bits: &[u8]) -> String {
        let bits = &bits[..bits.len().min(TEXT_BITS)];
        (0..self.lines(bits)).map(|k| self.text(bits, k)).collect()
    }
}

/// 0 and 1 in lines of 64, or packed into bytes with the first bit as the largest.
pub(in crate::ui) fn file_of(bits: &[u8], text: bool) -> Vec<u8> {
    if !text {
        return bits.chunks(8).map(|b| (0..8).fold(0, |v, k| v << 1 | b.get(k).unwrap_or(&0))).collect();
    }
    let mut out = Vec::with_capacity(bits.len() + bits.len() / 64 + 1);
    for line in bits.chunks(64) {
        out.extend(line.iter().map(|b| b'0' + b));
        if line.len() == 64 {
            out.push(b'\n');
        }
    }
    out.push(b'\n');
    out
}
fn save(name: &str, bits: &[u8]) -> Result<String, String> {
    if name.is_empty() {
        return Err("Type a file name.".into());
    }
    let path = os::expand_home(name.as_bytes());
    let mut f = os::create_new(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "The file exists. Type a new name.".to_string(),
        _ => format!("Could not make {path}: {}", os::error_text(&e)),
    })?;
    let done = f.write_all(&file_of(bits, path.len() > 4 && path.ends_with(b".txt"))).and_then(|()| os::close(f));
    done.map_err(|e| format!("Could not write {path}: {}", os::error_text(&e)))?;
    let text = format!("Wrote {} bits to {path}", bits.len());
    log_info!("analysis", "{text}");
    Ok(text)
}

/// What the rows of the raster come from: bits in a row, offset, rows at the pattern, inverted,
/// the pattern.
type RowsKey = (i64, i64, bool, bool, String);

/// The bits as a picture, a row under the row before it.
#[derive(Default)]
pub(in crate::ui) struct Raster {
    key: Option<RowsKey>,
    rows: Vec<Range<i64>>,
    /// The bits of the pattern; empty without one.
    mark: Vec<bool>,
    found: usize,
    bad_pattern: bool,
    view: Option<(View, View)>,
    pub(in crate::ui) selected: Option<usize>,
    picture: Picture,
}
impl Raster {
    /// The bits are new.
    pub(super) fn clear(&mut self) {
        (self.key, self.selected) = (None, None);
    }
    fn update(&mut self, bits: &[u8], look: &Look) {
        let key = (look.row_bits, look.row_offset, look.rows_at_pattern, look.invert, look.pattern.clone());
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let pattern = parse_bit_pattern(look.pattern.as_bytes());
        self.bad_pattern = pattern.is_none();
        let pattern = pattern.unwrap_or_default();
        let hits = find_bits(bits, &pattern, look.invert, bits.len());
        self.mark = vec![false; if hits.is_empty() { 0 } else { bits.len() }];
        hits.iter().for_each(|at| self.mark[*at..at + pattern.len()].fill(true));
        self.found = hits.len();
        let starts = Some(&hits[..]).filter(|h| look.rows_at_pattern && !h.is_empty());
        self.rows = bit_rows(bits.len(), look.row_bits as usize, look.row_offset, starts);
        // Other rows: all of them again.
        if self.key.as_ref().is_none_or(|old| (old.0, old.2) != (key.0, key.2)) {
            self.view = None;
        }
        self.key = Some(key);
        self.picture.stale();
    }
    /// The bit in a column of a row.
    fn bit(&self, row: usize, column: i64, look: &Look) -> Option<usize> {
        let r = self.rows.get(row)?;
        let i = r.start + swapped(column, look.lsb_first);
        ((0..look.row_bits).contains(&column) && i >= 0 && i < r.end).then_some(i as usize)
    }
    /// The row and the column of a bit.
    fn place(&self, bit: usize, look: &Look) -> Option<(usize, i64)> {
        let i = bit as i64;
        let after = self.rows.partition_point(|r| r.start <= i);
        // With rows at a pattern, the row before can have it.
        let row = (after.saturating_sub(2)..after).rev().find(|k| self.rows[*k].contains(&i))?;
        Some((row, swapped(i - self.rows[row].start, look.lsb_first)))
    }
    /// The rows from `r0` to `r1`; `(rows, columns)` of them for a pixel, which shows their mean.
    fn image(&self, bits: &[u8], (r0, r1): (usize, usize), per: (usize, usize), look: &Look) -> egui::ColorImage {
        let (w, x) = (look.row_bits as usize, u32::from(look.invert));
        let size = [w.div_ceil(per.1), (r1 - r0).div_ceil(per.0)];
        let color = |x0: usize, y: usize| {
            let (mut ones, mut count, mut marked) = (0u32, 0u32, 0u32);
            let first = r0 + y * per.0;
            for row in first..r1.min(first + per.0) {
                for column in x0 * per.1..w.min((x0 + 1) * per.1) {
                    let Some(i) = self.bit(row, column as i64, look) else { continue };
                    count += 1;
                    ones += u32::from(bits[i]) ^ x;
                    marked += u32::from(self.mark.get(i).is_some_and(|m| *m));
                }
            }
            if count == 0 {
                return Color32::from_rgb(64, 66, 74);
            }
            let f = ones as f32 / count as f32;
            let level = |from: f32, to: f32| (from + (to - from) * f) as u8;
            if marked * 2 >= count {
                Color32::from_rgb(level(110.0, 255.0), level(50.0, 176.0), level(0.0, 64.0))
            } else {
                Color32::from_gray(level(8.0, 240.0))
            }
        };
        // The first row of a picture is at the largest y: here the last row.
        let rows = (0..size[1]).rev();
        egui::ColorImage::new(
            size,
            rows.flat_map(|y| (0..size[0]).map(move |x| (x, y))).map(|(x, y)| color(x, y)).collect(),
        )
    }
}
/// The other end of its byte.
fn swapped(column: i64, lsb_first: bool) -> i64 {
    if lsb_first {
        column.div_euclid(8) * 8 + 7 - column.rem_euclid(8)
    } else {
        column
    }
}

impl Analysis {
    pub(super) fn demodulation(&mut self, ui: &mut Ui, r: Option<&AnaRes>, v: &mut Viewer, snapshots: &mut Snapshots) {
        let p = &mut self.req.digital;
        ui.horizontal_wrapped(|ui| {
            ui.label("Mode");
            choose(ui, "mode", &mut p.mode, 7.0, DemodMode::ALL.map(|m| (m, m.name().to_string())));
            label(ui, "Rate", width(ui, 10.0));
            optional(ui, "bit rate", &mut p.rate, "Bd", 10.0, "estimate", "");
            if matches!(p.mode, DemodMode::Ook | DemodMode::Fsk) {
                ui.checkbox(&mut p.auto_threshold, "Auto threshold");
                if !p.auto_threshold {
                    let unit = if p.mode == DemodMode::Fsk { "Hz" } else { "FS" };
                    p.threshold = si_field(ui, "level", p.threshold, unit, 9.0, "").unwrap_or(p.threshold);
                }
            } else {
                ui.checkbox(&mut p.differential, "Differential").on_hover_text(
                    "A symbol is the phase change from the symbol before it.\n\
                     This removes the phase ambiguity of the carrier recovery.",
                );
            }
            label(ui, "Timing loop", width(ui, 6.0));
            let tip = "The gain of the Gardner timing loop. 0 = fixed timing from the estimate.";
            if let Some(gain) = si_field(ui, "loop", p.loop_gain, "", 6.0, tip) {
                p.loop_gain = gain.clamp(0.0, 0.5);
            }
        });
        let Some((r, Ok(Output::Demod(d)))) = r.map(|r| (r, &r.out)) else { return };
        // The mode of the result, not of the control: after a change of the mode the old result
        // stays until the new one is there.
        let mode = r.req.digital.mode;
        let psk = matches!(mode, DemodMode::Bpsk | DemodMode::Qpsk);
        let unit = if mode == DemodMode::Fsk { "Hz" } else { "FS" };
        ui.label(format!(
            "{} symbols, {} bits{} at {}, {}",
            d.sym_t.len(),
            d.bits.len(),
            if d.truncated { " (the first only)" } else { "" },
            fmt_si(d.rate, "Bd", 7),
            match psk {
                true => format!("carrier offset {}", fmt_si(d.carrier_hz, "Hz", 6)),
                false => format!("threshold {}", fmt_si(d.threshold, unit, 5)),
            }
        ));
        self.bit_controls(ui, d, v);
        let raster = self.look.bits == 2;
        if raster {
            self.raster.update(&d.bits, &self.look);
            self.raster_controls(ui, d);
        }
        let error = d.error.as_ref().filter(|e| psk && !e.evm.is_empty());
        if let Some(e) = error {
            ui.horizontal(|ui| {
                let text = format!(
                    "EVM {:.2} % RMS ({:.1} dB), peak {:.1} % at {}.   Magnitude error {:.2} %, phase error {:.2} deg RMS",
                    100.0 * e.evm_rms,
                    e.evm_db(),
                    100.0 * e.evm_peak,
                    fmt_si(d.sym_t[e.peak_at], "s", 7),
                    100.0 * e.mag_rms,
                    e.ph_rms.to_degrees()
                );
                ui.label(text).on_hover_text(
                    "The distance of each symbol from the nearest ideal point, relative to the size of the\n\
                     ideal points. The MER is the same value in dB with a positive sign.",
                );
                if e.unsure {
                    ui.colored_label(WARN, "Many symbols can be wrong: the real EVM is higher");
                }
            });
        }
        self.stale_note(ui, "This result is for the region and channel before you selected a symbol.");

        let (room, gap) = (ui.available_size(), ui.spacing().item_spacing.y);
        let height = if error.is_some() { ((room.y - gap) * 0.54).floor() } else { room.y };
        ui.horizontal_top(|ui| {
            let size = vec2((room.x * 0.5).floor(), height);
            let left = if raster { self.raster(ui, size, d, v) } else { self.bit_text(ui, size, d) };
            if psk {
                // The labels take more room beside the plot than under it: this makes it square.
                let more = em(ui) * 3.6;
                let side = (ui.available_width() - more).min(height);
                self.symbol_points(ui, vec2(side + more, side), d, error, snapshots);
            } else {
                self.decisions(ui, height, d, mode, snapshots);
            }
            if raster {
                snapshots.extend(SnapPlot::Analysis, left);
            }
        });
        if let Some(e) = error {
            self.symbol_errors(ui, d, e, v);
        }
    }

    /// Symbol `k` in the viewer. The result stays, although the region can follow the view.
    fn select_symbol(&mut self, k: usize, d: &DigitalRes, v: &mut Viewer) {
        (self.symbol, self.hold.symbols) = (Some(k), true);
        v.set_view(d.sym_t[k] - 10.0 / d.rate, d.sym_t[k] + 10.0 / d.rate);
    }
    fn writing(&self) -> Writing {
        Writing { hex: self.look.bits == 1, invert: self.look.invert, lsb_first: self.look.lsb_first }
    }

    fn bit_controls(&mut self, ui: &mut Ui, d: &DigitalRes, v: &mut Viewer) {
        ui.horizontal_wrapped(|ui| {
            let look = &mut self.look;
            ui.label("Bits as");
            let all = ["Text", "Hexadecimal", "Raster"];
            choose(ui, "bits", &mut look.bits, 11.0, all.iter().enumerate().map(|(k, n)| (k, n.to_string())));
            ui.checkbox(&mut look.invert, "Invert").on_hover_text("Show each 0 as 1 and each 1 as 0");
            if look.bits > 0 {
                ui.checkbox(&mut look.lsb_first, "LSB first").on_hover_text(
                    "The first bit of each byte is its least significant bit.\n\
                     Raster: the bytes start at the start of each row.",
                );
            }
            if ui.button("Copy bits").clicked() {
                ui.copy_text(self.writing().all(&d.bits));
                v.status = "Copied the bits".into();
            }
            label(ui, "File", width(ui, 30.0) + 80.0);
            let name = TextEdit::singleline(&mut self.look.bits_file).desired_width(width(ui, 30.0) - 8.0);
            ui.add(name).on_hover_text(
                "A .txt file gets the bits as 0 and 1 characters; another file gets them packed\n\
                 into bytes, the first bit in the most significant bit. wvt does not replace a file.\n\
                 The file gets the bits as the demodulator gave them: Invert and LSB first do not change it.",
            );
            if ui.button("Save bits").clicked() {
                self.saved = Some(save(&self.look.bits_file, &d.bits));
            }
            match &self.saved {
                Some(Ok(text)) => drop(ui.label(weak(text))),
                Some(Err(text)) => drop(ui.colored_label(WARN, text)),
                None => {}
            }
        });
    }

    fn raster_controls(&mut self, ui: &mut Ui, d: &DigitalRes) {
        let look = &mut self.look;
        ui.horizontal_wrapped(|ui| {
            ui.label("Bits per row");
            number_field(ui, &mut look.row_bits, 1..=MAX_ROW, 0.2);
            label(ui, "Offset", width(ui, 8.0));
            let offset = ui.scope(|ui| number_field(ui, &mut look.row_offset, -MAX_ROW..=d.bits.len() as i64, 0.2));
            offset.response.on_hover_text("Moves the start of each row by this number of bits");
            ui.label("Repeats:").on_hover_text(
                "The row lengths at which the most bits are the same as the bit above them.\n\
                 The percentage is the part of the bits that repeats. Click one to use it.",
            );
            if d.periods.is_empty() {
                ui.label(weak("none found"));
            }
            for p in d.periods.iter().take(6) {
                let (n, part) = (p.len, 100.0 * p.score);
                let tip = format!("Rows of {n} bits: {part:.0} % of the bits are the same as the bit {n} before them");
                if ui.small_button(format!("{n} ({part:.0} %)")).on_hover_text(tip).clicked() {
                    look.row_bits = n as i64;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Pattern");
            let field = TextEdit::singleline(&mut look.pattern).desired_width(width(ui, 20.0)).char_limit(255);
            ui.add(field.hint_text("0110... or 0x2dd4")).on_hover_text(
                "Highlights each occurrence of these bits in orange, for example a sync word.\n\
                 Type 0 and 1, or hexadecimal digits after 0x. The bits are compared after Invert.",
            );
            let tip = "Start a new row at each occurrence of the pattern, for frames that do not have the same length";
            ui.checkbox(&mut look.rows_at_pattern, "Rows start at the pattern").on_hover_text(tip);
            if self.raster.bad_pattern {
                ui.colored_label(WARN, "Type 0 and 1, or 0x and hexadecimal digits");
            } else if !look.pattern.trim().is_empty() {
                ui.label(weak(format!("{} found", self.raster.found)));
            }
        });
    }

    /// Only the lines on the screen are made.
    fn bit_text(&self, ui: &mut Ui, size: egui::Vec2, d: &DigitalRes) -> Rect {
        let writing = self.writing();
        let area = ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(size);
            ui.painter().rect_filled(Rect::from_min_size(ui.min_rect().min, size), 3.0, ui.visuals().extreme_bg_color);
            let line = ui.text_style_height(&egui::TextStyle::Monospace);
            ui.spacing_mut().item_spacing.y = 2.0;
            let list = ScrollArea::both().auto_shrink([false, false]);
            list.show_rows(ui, line, writing.lines(&d.bits), |ui, seen| {
                for k in seen {
                    ui.add(egui::Label::new(RichText::new(writing.text(&d.bits, k).trim_end()).monospace()).extend());
                }
            });
        });
        area.response.rect
    }

    fn raster(&mut self, ui: &mut Ui, size: egui::Vec2, d: &DigitalRes, v: &mut Viewer) -> Rect {
        self.raster.update(&d.bits, &self.look); // the controls can have changed it
        let (look, raster) = (&self.look, &mut self.raster);
        let all = (View::new(0.0, look.row_bits as f64), View::new(0.0, raster.rows.len().max(1) as f64));
        let (mut x, mut y) = raster.view.unwrap_or(all);
        let options = Options { size, inverted: true, ..Default::default() };
        let (mut outer, mut clicked) = (Rect::NOTHING, None);
        let (x_axis, y_axis) = (
            over(&mut x, all.0, all.0.span().min(4.0), Format::Plain, "Bit in the row"),
            over(&mut y, all.1, all.1.span().min(4.0), Format::Plain, "Row"),
        );
        plot(ui, "raster", options, x_axis, y_axis, |p| {
            outer = p.outer;
            let (sx, sy, n) = (p.x_view(), p.y_view(), raster.rows.len());
            let r0 = (sy.min.floor().max(0.0) as usize).min(n);
            let r1 = (sy.max.ceil().max(0.0) as usize).min(n);
            if r1 > r0 {
                // Not more rows and columns than the plot has pixels.
                let pixels = p.rect.size() * p.ui.pixels_per_point();
                let rows = ((r1 - r0) as f64 / f64::from(pixels.y.max(1.0))).ceil().max(1.0) as usize;
                let columns = (sx.span() / f64::from(pixels.x.max(1.0))).floor().max(1.0) as usize;
                let key = [r0 as f64, r1 as f64, rows as f64, columns as f64, f64::from(u8::from(look.lsb_first))];
                let mut picture = std::mem::take(&mut raster.picture);
                let wide = (look.row_bits as usize).div_ceil(columns) * columns;
                let tall = (r1 - r0).div_ceil(rows) * rows;
                let place = (View::new(0.0, wide as f64), View::new(r0 as f64, (r0 + tall) as f64));
                picture.show(p, key, place, || raster.image(&d.bits, (r0, r1), (rows, columns), look));
                raster.picture = picture;
            }
            if let Some((row, column)) = raster.selected.and_then(|b| raster.place(b, look)) {
                let (row, column) = (row as f64, column as f64);
                let bit = p.area(View::new(column, column + 1.0), View::new(row, row + 1.0));
                p.painter().rect_stroke(bit, 0.0, Stroke::new(2.0, C), StrokeKind::Middle);
            }
            let bit_at = |x: f64, y: f64| if y < 0.0 { None } else { raster.bit(y as usize, x.floor() as i64, look) };
            let symbol =
                |i: usize| Some(i / d.bits_per_symbol.max(1) + d.first_bit_symbol).filter(|s| *s < d.sym_t.len());
            if let Some((i, (x, y))) = p.pointer.and_then(|(x, y)| Some((bit_at(x, y)?, (x, y)))) {
                let at = symbol(i).map_or(String::new(), |s| format!("\nAt {}", fmt_si(d.sym_t[s], "s", 8)));
                let bit = d.bits[i] ^ u8::from(look.invert);
                pointer_note(p, "bit", &format!("Bit {i}: {bit}\nRow {}, column {}{at}", y as usize, x as usize));
            }
            clicked = p.clicked.and_then(|(x, y, _)| bit_at(x, y)).and_then(|i| Some((i, symbol(i)?)));
        });
        raster.view = Some((x, y));
        if let Some((bit, symbol)) = clicked {
            raster.selected = Some(bit);
            self.select_symbol(symbol, d, v);
        }
        outer
    }

    /// PSK: the symbols after the carrier, and the ideal ones.
    fn symbol_points(
        &self,
        ui: &mut Ui,
        size: egui::Vec2,
        d: &DigitalRes,
        error: Option<&SymbolError>,
        snapshots: &mut Snapshots,
    ) {
        let n = d.soft.len().min(d.soft_q.len()).min(20_000);
        let wide = |v: &[f32]| v[..n].iter().map(|v| f64::from(*v)).collect::<Vec<f64>>();
        let (i, q) = (wide(&d.soft), wide(&d.soft_q));
        let most = i.iter().chain(&q).fold(0.0, |m: f64, v| m.max(v.abs()));
        let all = View::new(-1.08 * most.max(1e-9), 1.08 * most.max(1e-9));
        let axes = ((all, Format::Plain, "I"), (all, Format::Plain, "Q"));
        fixed(ui, "symbols", size, &[], axes, |p| {
            p.dots(&i, &q, 2.5, A);
            if let Some(e) = error {
                let quad = d.bits_per_symbol == 2;
                let c = e.scale * if quad { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
                let rows: &[f64] = if quad { &[c, -c] } else { &[0.0] };
                for (x, y) in [c, -c].into_iter().flat_map(|x| rows.iter().map(move |y| (x, *y))) {
                    let (at, line) = (p.at(x, y), Stroke::new(2.0, B));
                    p.painter().hline(at.x - 7.0..=at.x + 7.0, at.y, line);
                    p.painter().vline(at.x, at.y - 7.0..=at.y + 7.0, line);
                }
            }
            if let Some(k) = self.symbol.filter(|k| *k < d.soft_q.len()) {
                let at = p.at(d.soft[k].into(), d.soft_q[k].into());
                p.painter().circle_stroke(at, 6.0, Stroke::new(2.0, C));
            }
            snapshots.note_plot(SnapPlot::Analysis, p, None);
        });
    }

    /// OOK and FSK: the value of each symbol, from the threshold.
    fn decisions(&mut self, ui: &mut Ui, height: f32, d: &DigitalRes, mode: DemodMode, snapshots: &mut Snapshots) {
        let n = d.soft.len();
        let all = View::new(0.0, n.max(1) as f64);
        let mut x = self.decided.unwrap_or(View::new(0.0, all.max.min(200.0)));
        let mut y = View::fit(d.soft.iter().map(|v| f64::from(*v))).unwrap_or(View::new(-1.0, 1.0));
        let x_axis = over(&mut x, all, all.max.min(4.0), Format::Plain, "Symbol");
        let name = if mode == DemodMode::Fsk { "Hz from the threshold" } else { "Amplitude from the threshold" };
        let size = vec2(ui.available_width(), height);
        plot(
            ui,
            "decisions",
            Options { size, ..Default::default() },
            x_axis,
            whole(&mut y, Format::Plain, name),
            |p| {
                let seen = p.x_view();
                let a = (seen.min.floor().max(0.0) as usize).min(n);
                let b = (seen.max.ceil().max(0.0) as usize + 1).clamp(a, n);
                let (xs, ys): (Vec<f64>, Vec<f64>) = (a..b).map(|k| (k as f64, f64::from(d.soft[k]))).unzip();
                p.line(&xs, &ys, A);
                if b - a <= 1000 {
                    p.dots(&xs, &ys, 4.0, A);
                }
                p.hline(0.0, B);
                if let Some(k) = self.symbol {
                    p.vline(k as f64, C);
                }
                snapshots.note_plot(SnapPlot::Analysis, p, None);
            },
        );
        self.decided = Some(x);
    }

    /// The error of each symbol over time. A click shows the symbol in the viewer.
    fn symbol_errors(&mut self, ui: &mut Ui, d: &DigitalRes, e: &SymbolError, v: &mut Viewer) {
        let mut wanted = None;
        ui.horizontal(|ui| {
            ui.label("Show");
            let all = ERRORS.iter().enumerate().map(|(k, n)| (k as i64, n.to_string()));
            choose(ui, "error", &mut self.look.error_plot, 15.0, all);
            let tip = "Select the symbol with the largest EVM and show it";
            wanted = ui.button("Worst symbol").on_hover_text(tip).clicked().then_some(e.peak_at);
            if let Some(k) = self.symbol.filter(|k| *k < e.evm.len()) {
                ui.label(format!(
                    "Symbol {k} at {}: EVM {:.1} %, magnitude {:+.1} %, phase {:+.1} deg",
                    fmt_si(d.sym_t[k], "s", 8),
                    100.0 * e.evm[k],
                    100.0 * e.mag[k],
                    e.ph[k].to_degrees()
                ));
            }
        });
        let phase = self.look.error_plot == 2;
        let (values, unit) = match self.look.error_plot {
            1 => (&e.mag, 100.0),
            2 => (&e.ph, 1f64.to_degrees()),
            _ => (&e.evm, 100.0),
        };
        let signed = self.look.error_plot != 0;
        let times = &d.sym_t;
        let all = View::new(times[0], times[times.len() - 1].max(times[0] + 1e-12));
        let tab = &mut self.tabs[AnaKind::Demod as usize];
        tab.fit_to(all, View::new(0.0, 1.0));
        // The symbols in view. Few: a dot for each one. Many: the largest error of each group.
        let (a, b) = (times.partition_point(|t| *t < tab.x.min), times.partition_point(|t| *t <= tab.x.max));
        let n = b.saturating_sub(a);
        let per = if n <= 5000 { 1 } else { n / 2000 };
        let largest = |from: usize, to: usize| {
            (from..to).reduce(|m, k| if values[k].abs() > values[m].abs() { k } else { m }).unwrap_or(from)
        };
        let point = |k: usize| (times[k], f64::from(values[k]) * unit);
        let (xs, ys): (Vec<f64>, Vec<f64>) = (a..b).step_by(per).map(|k| point(largest(k, b.min(k + per)))).unzip();
        // The RMS of groups of symbols, or the mean of the errors with a sign.
        let group = (n / 400).max(16);
        let trend = |k: usize| {
            let of = |v: &f32| if signed { f64::from(*v) } else { f64::from(*v).powi(2) };
            let mean = values[k..k + group].iter().map(of).sum::<f64>() / group as f64;
            (0.5 * (times[k] + times[k + group - 1]), if signed { mean } else { mean.sqrt() } * unit)
        };
        let starts = (a..b).step_by(group).take_while(|k| k + group <= b);
        let (tx, ty): (Vec<f64>, Vec<f64>) = starts.map(trend).unzip();
        let mut y = View::fit(ys.iter().chain(&ty).copied()).unwrap_or(View::new(0.0, 1.0));
        let x_axis = over(&mut tab.x, all, all.span() * 1e-6, SECONDS, "");
        let y_axis = whole(&mut y, Format::Plain, if phase { "Degrees" } else { "%" });
        let size = ui.available_size().max(vec2(0.0, em(ui) * 6.0));
        let selected = self.symbol;
        plot(ui, "errors", Options { size, ..Default::default() }, x_axis, y_axis, |p| {
            if per == 1 {
                p.dots(&xs, &ys, 2.5, A);
            } else {
                p.line(&xs, &ys, A);
            }
            let trend = tx.iter().zip(&ty).map(|(x, y)| p.at(*x, *y)).collect::<Vec<_>>();
            p.painter().line(trend, Stroke::new(2.0, B));
            if let Some(k) = selected.filter(|k| *k < times.len()) {
                p.vline(times[k], C);
            }
            if let Some((t, _, _)) = p.clicked.filter(|_| n > 0) {
                let after = times.partition_point(|x| *x < t).min(times.len() - 1);
                let before = after.saturating_sub(1);
                let near = if t - times[before] < times[after] - t { before } else { after };
                // In a group, the one that is drawn.
                let around = (near.saturating_sub(per), times.len().min(near + per));
                wanted = Some(if per > 1 { largest(around.0, around.1) } else { near });
            }
        });
        if let Some(k) = wanted {
            self.select_symbol(k, d, v);
        }
    }
}
