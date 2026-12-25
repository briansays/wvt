//! A plot on the painter of egui, with the interactions that wvt has from ImPlot: drag to pan,
//! wheel to zoom at the pointer, right-drag for a box, double click to fit; on an axis, only that
//! axis. Plots are linked when they borrow the same view.
use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, FontId, Id, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Shape,
    Stroke, Ui, Vec2,
};

use crate::axis::{x_ticks, y_ticks, Format, View};

pub struct Axis<'a> {
    pub view: &'a mut View,
    /// How far the view can go.
    pub limits: View,
    pub min_span: f64,
    /// What a double click shows.
    pub fit: Option<View>,
    pub format: Format,
    /// Beside the axis; "" = none.
    pub label: &'a str,
}

#[derive(Default)]
pub struct Options {
    pub size: Vec2,
    /// The y axis has its small values at the top.
    pub inverted: bool,
    /// The mouse does something else: it moves neither the axes nor what is on the plot.
    pub locked: bool,
    /// The names and colors of the traces, over the plot.
    pub legend: Vec<(&'static str, Color32)>,
}

/// Data to screen.
#[derive(Clone, Copy)]
struct Map {
    view: View,
    from: f32,
    to: f32,
}
impl Map {
    /// Not far off the screen: the painter has 32-bit numbers.
    fn screen(self, v: f64) -> f32 {
        let part = ((v - self.view.min) / self.view.span()).clamp(-20.0, 20.0);
        (f64::from(self.from) + part * f64::from(self.to - self.from)) as f32
    }
    fn data(self, p: f32) -> f64 {
        self.view.min + f64::from(p - self.from) / f64::from(self.to - self.from) * self.view.span()
    }
    fn per_point(self) -> f64 {
        self.view.span() / f64::from(self.to - self.from)
    }
}

pub struct Plot<'a> {
    pub ui: &'a mut Ui,
    painter: egui::Painter,
    outside: egui::Painter,
    /// Inside the axes, and with them.
    pub rect: Rect,
    pub outer: Rect,
    x: Map,
    y: Map,
    id: Id,
    /// The pointer over the plot, in data coordinates.
    pub pointer: Option<(f64, f64)>,
    /// A click with these keys.
    pub clicked: Option<(f64, f64, Modifiers)>,
    /// A right click that was no drag.
    pub menu: bool,
    pub response: egui::Response,
    locked: bool,
}

/// The height of a line of text: the unit of the layout, as in the C++ window.
pub fn em(ui: &Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body)
}
fn font(ui: &Ui) -> FontId {
    egui::TextStyle::Body.resolve(ui.style())
}
pub fn text_width(ui: &Ui, text: &str) -> f32 {
    let font = font(ui);
    ui.painter().layout_no_wrap(text.to_owned(), font, Color32::WHITE).size().x
}

/// The width beside the plot area for the y labels: the same for all plots of a column, so that
/// their x axes line up.
pub fn y_axis_width(ui: &Ui) -> f32 {
    em(ui) * 5.4
}

pub fn plot(ui: &mut Ui, name: &str, o: Options, x: Axis, y: Axis, draw: impl FnOnce(&mut Plot)) {
    let id = ui.scope_id().with(name);
    let (outer, _) = ui.allocate_exact_size(o.size, Sense::hover());
    if !ui.is_rect_visible(outer) {
        return;
    }
    let em = em(ui);
    let font = font(ui);
    let head = if o.legend.is_empty() { em * 0.7 } else { em * 1.7 };
    let foot = if x.label.is_empty() { em * 2.0 } else { em * 2.7 };
    let rect = Rect::from_min_max(outer.min + vec2(y_axis_width(ui), head), outer.max - vec2(em * 1.6, foot));
    if rect.width() < 8.0 || rect.height() < 8.0 {
        return;
    }

    let area = ui.interact(rect, id, Sense::click_and_drag());
    let x_strip = Rect::from_min_max(rect.left_bottom(), pos2(rect.right(), outer.bottom()));
    let y_strip = Rect::from_min_max(pos2(outer.left(), rect.top()), rect.left_bottom());
    let on_x = ui.interact(x_strip, id.with("x"), Sense::click_and_drag());
    let on_y = ui.interact(y_strip, id.with("y"), Sense::click_and_drag());

    let x_map = |v: View| Map { view: v, from: rect.left(), to: rect.right() };
    let y_map = |v: View| match o.inverted {
        true => Map { view: v, from: rect.top(), to: rect.bottom() },
        false => Map { view: v, from: rect.bottom(), to: rect.top() },
    };
    let (mut vx, mut vy) = (*x.view, *y.view);
    let moving = [(&area, true, true), (&on_x, true, false), (&on_y, false, true)];

    // Before the drawing, so that the plot is never a frame behind the pointer.
    let (scroll, pinch, pointer) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta(), i.pointer.latest_pos()));
    for (r, does_x, does_y) in moving.into_iter().filter(|_| !o.locked) {
        if r.dragged_by(PointerButton::Primary) {
            let d = r.drag_delta();
            if does_x {
                vx = vx.shift(-f64::from(d.x) * x_map(vx).per_point());
            }
            if does_y {
                vy = vy.shift(-f64::from(d.y) * y_map(vy).per_point());
            }
        }
        if let (true, Some(p)) = (r.contains_pointer(), pointer) {
            // A notch of a wheel is 40 points, and one tenth of the span as in ImPlot.
            let factor = (-f64::from(scroll) / 40.0 * 0.0953).exp() / f64::from(pinch);
            if factor != 1.0 {
                if does_x {
                    vx = vx.zoom(x_map(vx).data(p.x), factor);
                }
                if does_y {
                    vy = vy.zoom(y_map(vy).data(p.y), factor);
                }
                // Not also for the scroll area around the plot.
                ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            }
        }
        if r.double_clicked() {
            if let (true, Some(fit)) = (does_x, x.fit) {
                vx = fit;
            }
            if let (true, Some(fit)) = (does_y, y.fit) {
                vy = fit;
            }
        }
    }
    // The box
    let mut zoom_box = None;
    let start = id.with("box");
    if area.drag_started_by(PointerButton::Secondary) && !o.locked {
        if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(pointer) {
            ui.data_mut(|d| d.insert_temp(start, p));
        }
    }
    if let (Some(a), Some(b)) = (ui.data(|d| d.get_temp::<Pos2>(start)), pointer) {
        let part = Rect::from_two_pos(a, rect.clamp(b));
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            ui.data_mut(|d| d.remove::<Pos2>(start));
        } else if area.dragged_by(PointerButton::Secondary) {
            zoom_box = Some(part);
        } else {
            ui.data_mut(|d| d.remove::<Pos2>(start));
            if part.width() > 4.0 && part.height() > 4.0 {
                let ends = |m: Map, a: f32, b: f32| {
                    let (a, b) = (m.data(a), m.data(b));
                    View::new(a.min(b), a.max(b))
                };
                vx = ends(x_map(vx), part.left(), part.right());
                vy = ends(y_map(vy), part.top(), part.bottom());
            }
        }
    }
    *x.view = vx.inside(x.limits, x.min_span);
    *y.view = vy.inside(y.limits, y.min_span);
    let (mx, my) = (x_map(*x.view), y_map(*y.view));

    let outside = ui.painter().clone();
    outside.rect_filled(rect, 0.0, Color32::from_rgb(13, 13, 15));
    let label = ui.visuals().text_color();
    let grid = Stroke::new(1.0, Color32::from_white_alpha(20));
    let ticks = x_ticks(mx.view, x.format, rect.width(), em, |t| text_width(ui, t));
    for v in &ticks.at {
        let at = pos2(mx.screen(*v), rect.bottom() + 3.0);
        outside.text(at, Align2::CENTER_TOP, x.format.text(*v, mx.view, ticks.step), font.clone(), label);
    }
    let y_values = y_ticks(my.view, y.format, rect.height(), em);
    for v in &y_values.at {
        let at = pos2(rect.left() - 5.0, my.screen(*v));
        outside.text(at, Align2::RIGHT_CENTER, y.format.text(*v, my.view, y_values.step), font.clone(), label);
    }
    if !x.label.is_empty() {
        let at = pos2(rect.center().x, outer.bottom());
        outside.text(at, Align2::CENTER_BOTTOM, x.label, font.clone(), label);
    }
    if !y.label.is_empty() {
        let text = outside.layout_no_wrap(y.label.to_owned(), font.clone(), label);
        let at = pos2(outer.left(), rect.center().y + text.size().x / 2.0);
        outside.add(egui::epaint::TextShape::new(at, text, label).with_angle(-std::f32::consts::FRAC_PI_2));
    }
    if !o.legend.is_empty() {
        let names: Vec<_> =
            o.legend.iter().map(|(n, c)| (outside.layout_no_wrap((*n).into(), font.clone(), label), *c)).collect();
        let width: f32 = names.iter().map(|(g, _)| g.size().x + em * 2.0).sum();
        let mut at = pos2(rect.center().x - width / 2.0, outer.top() + em * 0.1);
        for (text, color) in names {
            let line = at.y + text.size().y / 2.0;
            outside.hline(at.x..=at.x + em, line, Stroke::new(2.0, color));
            at.x += em * 1.3;
            let width = text.size().x;
            outside.galley(at, text, label);
            at.x += width + em * 0.7;
        }
    }

    let over = pointer.filter(|p| area.contains_pointer() && rect.contains(*p));
    let data = |p: Pos2| (mx.data(p.x), my.data(p.y));
    let clicked = area.clicked().then(|| area.interact_pointer_pos()).flatten().map(|p| {
        let (x, y) = data(p);
        (x, y, ui.input(|i| i.modifiers))
    });
    let mut p = Plot {
        painter: outside.with_clip_rect(rect.intersect(outside.clip_rect())),
        outside,
        ui,
        rect,
        outer,
        x: mx,
        y: my,
        id,
        pointer: over.map(data),
        clicked,
        menu: area.secondary_clicked(),
        response: area,
        locked: o.locked,
    };
    draw(&mut p);
    // Over the pictures and under the pointer; ImPlot has the grid under the traces, where a
    // waterfall hides it.
    for v in &ticks.at {
        p.painter.vline(mx.screen(*v), rect.y_range(), grid);
    }
    for v in &y_values.at {
        p.painter.hline(rect.x_range(), my.screen(*v), grid);
    }
    if let Some(part) = zoom_box {
        p.painter.rect_filled(part, 0.0, Color32::from_rgba_unmultiplied(255, 255, 0, 30));
        p.painter.rect_stroke(part, 0.0, Stroke::new(1.0, Color32::YELLOW), egui::StrokeKind::Inside);
    }
}

impl Plot<'_> {
    pub fn x_view(&self) -> View {
        self.x.view
    }
    pub fn y_view(&self) -> View {
        self.y.view
    }
    /// What `points` on the screen are in x and y.
    pub fn distance(&self, points: Vec2) -> (f64, f64) {
        (f64::from(points.x) * self.x.per_point().abs(), f64::from(points.y) * self.y.per_point().abs())
    }
    pub fn at(&self, x: f64, y: f64) -> Pos2 {
        pos2(self.x.screen(x), self.y.screen(y))
    }
    /// What is at a place on the screen, also beside the plot.
    pub fn data(&self, p: Pos2) -> (f64, f64) {
        (self.x.data(p.x), self.y.data(p.y))
    }
    pub fn area(&self, x: View, y: View) -> Rect {
        Rect::from_two_pos(self.at(x.min, y.min), self.at(x.max, y.max))
    }
    /// Clipped to the plot.
    pub fn painter(&self) -> &egui::Painter {
        &self.painter
    }
    /// A texture over `x` and `y`. Its first row is at the largest y.
    pub fn picture(&self, texture: egui::TextureId, x: View, y: View) {
        if let Some((rect, uv)) = self.visible(x, y) {
            let uv = Rect { min: pos2(uv.min.x, 1.0 - uv.min.y), max: pos2(uv.max.x, 1.0 - uv.max.y) };
            self.painter.image(texture, rect, uv, Color32::WHITE);
        }
    }
    /// Bars of the same width beside each other over `x`, from the bottom of the plot.
    pub fn bars(&self, x: View, heights: impl ExactSizeIterator<Item = f64>, color: Color32) {
        let width = x.span() / heights.len().max(1) as f64;
        let mut mesh = egui::Mesh::default();
        for (k, h) in heights.enumerate().filter(|(_, h)| *h > self.y.view.min) {
            let from = x.min + k as f64 * width;
            mesh.add_colored_rect(self.area(View::new(from, from + width), View::new(self.y.view.min, h)), color);
        }
        self.painter.add(mesh);
    }
    /// A mark of `size` points at each point.
    pub fn dots(&self, xs: &[f64], ys: &[f64], size: f32, color: Color32) {
        let mut mesh = egui::Mesh::default();
        for (x, y) in xs.iter().zip(ys).filter(|(x, y)| self.x.view.contains(**x) && self.y.view.contains(**y)) {
            mesh.add_colored_rect(Rect::from_center_size(self.at(*x, *y), Vec2::splat(size)), color);
        }
        self.painter.add(mesh);
    }
    pub fn vline(&self, x: f64, color: Color32) {
        if self.x.view.contains(x) {
            self.painter.vline(self.x.screen(x), self.rect.y_range(), Stroke::new(1.0, color));
        }
    }
    pub fn hline(&self, y: f64, color: Color32) {
        if self.y.view.contains(y) {
            self.painter.hline(self.rect.x_range(), self.y.screen(y), Stroke::new(1.0, color));
        }
    }
    /// The part inside the plot of a picture over `x` and `y`: where it goes, and what of it
    /// (0 to 1 from the minimum of x and y).
    pub fn visible(&self, x: View, y: View) -> Option<(Rect, Rect)> {
        let part = |v: View, seen: View| {
            let (lo, hi) = (v.min.max(seen.min), v.max.min(seen.max));
            let of = |a: f64| ((a - v.min) / v.span()) as f32;
            (hi > lo && v.span() > 0.0).then(|| (View::new(lo, hi), of(lo), of(hi)))
        };
        let ((x, u0, u1), (y, v0, v1)) = (part(x, self.x.view)?, part(y, self.y.view)?);
        // The y axis can have its small values at the top or at the bottom.
        let down = self.y.to > self.y.from;
        let (top, bottom) = if down { (v0, v1) } else { (v1, v0) };
        Some((self.area(x, y), Rect { min: pos2(u0, top), max: pos2(u1, bottom) }))
    }
    pub fn add(&self, shape: impl Into<Shape>) {
        self.painter.add(shape);
    }

    /// The points of a trace, `xs` rising. More of them than the screen shows become the lowest
    /// and the highest one of each column, so no peak is lost. Not finite values are gaps.
    fn reduced(&self, xs: &[f64], ys: &[f64]) -> Vec<Vec<Pos2>> {
        let n = xs.len().min(ys.len());
        let first = xs[..n].partition_point(|x| *x < self.x.view.min).saturating_sub(1);
        let last = (xs[..n].partition_point(|x| *x <= self.x.view.max) + 1).min(n);
        if first >= last {
            return Vec::new();
        }
        let columns = self.rect.width() * self.ui.pixels_per_point();
        let per = (((last - first) as f32 / columns.max(1.0)) as usize).max(1);
        let (mut runs, mut run) = (Vec::new(), Vec::new());
        for from in (first..last).step_by(per) {
            let part = &ys[from..(from + per).min(last)];
            let (mut lo, mut hi, mut gap) = (None, None, false);
            for (k, v) in part.iter().enumerate() {
                if !v.is_finite() {
                    gap = true;
                    continue;
                }
                if lo.is_none_or(|l: usize| *v < part[l]) {
                    lo = Some(k);
                }
                if hi.is_none_or(|h: usize| *v > part[h]) {
                    hi = Some(k);
                }
            }
            if let (Some(lo), Some(hi)) = (lo, hi) {
                run.push(self.at(xs[from + lo.min(hi)], part[lo.min(hi)]));
                if lo != hi {
                    run.push(self.at(xs[from + lo.max(hi)], part[lo.max(hi)]));
                }
            }
            if gap && !run.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
        }
        if !run.is_empty() {
            runs.push(run);
        }
        runs
    }
    pub fn line(&self, xs: &[f64], ys: &[f64], color: Color32) {
        for run in self.reduced(xs, ys) {
            if let [only] = run[..] {
                self.painter.circle_filled(only, 1.0, color);
            } else {
                // Close to each other, thin lines would show the pixels between them as bands.
                let dense = run.len() as f32 > self.rect.width();
                self.painter.line(run, Stroke::new(if dense { 2.0 } else { 1.2 }, color));
            }
        }
    }
    fn drag_line(&mut self, name: &str, v: &mut f64, color: Color32, width: f32, upright: bool) -> bool {
        let map = if upright { self.x } else { self.y };
        let shown = map.view.contains(*v);
        let mut moved = false;
        let p = map.screen(*v);
        let range = p - 4.0..=p + 4.0;
        let grab = if upright {
            Rect::from_x_y_ranges(range, self.rect.y_range())
        } else {
            Rect::from_x_y_ranges(self.rect.x_range(), range)
        };
        let grab = grab.intersect(self.rect);
        let id = self.id.with(name);
        // A line that was dragged out of the plot stays with the pointer.
        if !self.locked && ((shown && grab.is_positive()) || self.ui.ctx().is_being_dragged(id)) {
            let r = self.ui.interact(grab, id, Sense::drag());
            if r.hovered() || r.dragged() {
                let icon = if upright { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical };
                self.ui.set_cursor_icon(icon);
            }
            if let (true, Some(at)) = (r.dragged_by(PointerButton::Primary), r.interact_pointer_pos()) {
                *v = map.data(if upright { at.x } else { at.y });
                moved = r.drag_delta() != Vec2::ZERO;
            }
        }
        if map.view.contains(*v) {
            let (p, stroke) = (map.screen(*v), Stroke::new(width, color));
            if upright {
                self.painter.vline(p, self.rect.y_range(), stroke);
            } else {
                self.painter.hline(self.rect.x_range(), p, stroke);
            }
        }
        moved
    }
    /// A line to move with the mouse. True when it moved.
    pub fn drag_x(&mut self, name: &str, x: &mut f64, color: Color32, width: f32) -> bool {
        self.drag_line(name, x, color, width, true)
    }
    pub fn drag_y(&mut self, name: &str, y: &mut f64, color: Color32, width: f32) -> bool {
        self.drag_line(name, y, color, width, false)
    }
    /// A box to move by its edges, its corners and its center. The ends can change places.
    pub fn drag_box(&mut self, name: &str, x: &mut [f64; 2], y: &mut [f64; 2], color: Color32) {
        const GRAB: f32 = 4.0;
        let id = self.id.with(name);
        // Which end of x and of y a handle moves; both for the center.
        #[derive(Clone, Copy)]
        struct Handle {
            x: [bool; 2],
            y: [bool; 2],
            icon: CursorIcon,
        }
        let (none, first, last, both) = ([false; 2], [true, false], [false, true], [true; 2]);
        let handle = |x, y, icon| Handle { x, y, icon };
        let (wide, tall) = (CursorIcon::ResizeHorizontal, CursorIcon::ResizeVertical);
        let diagonal = |down: bool| if down { CursorIcon::ResizeNwSe } else { CursorIcon::ResizeNeSw };
        let falls = (self.at(x[1], 0.0).x > self.at(x[0], 0.0).x) == (self.at(0.0, y[1]).y > self.at(0.0, y[0]).y);
        // The later ones are over the earlier ones.
        let handles = [
            handle(none, first, tall),
            handle(none, last, tall),
            handle(first, none, wide),
            handle(last, none, wide),
            handle(both, both, CursorIcon::Move),
            handle(first, first, diagonal(falls)),
            handle(last, last, diagonal(falls)),
            handle(first, last, diagonal(!falls)),
            handle(last, first, diagonal(!falls)),
        ];
        for (k, h) in handles.into_iter().enumerate() {
            let all = Rect::from_two_pos(self.at(x[0], y[0]), self.at(x[1], y[1]));
            let along = |ends: [bool; 2], a: f32, b: f32| match ends {
                [true, false] => a..=a,
                [false, true] => b..=b,
                [true, true] => (a + b) / 2.0..=(a + b) / 2.0,
                [false, false] => a.min(b)..=a.max(b),
            };
            let (p, q) = (self.at(x[0], y[0]), self.at(x[1], y[1]));
            let place = Rect::from_x_y_ranges(along(h.x, p.x, q.x), along(h.y, p.y, q.y)).expand(GRAB);
            let place = place.intersect(self.rect);
            let id = id.with(k);
            if self.locked || !(place.is_positive() || self.ui.ctx().is_being_dragged(id)) {
                continue;
            }
            let r = self.ui.interact(place, id, Sense::drag());
            if r.hovered() || r.dragged() {
                self.ui.set_cursor_icon(h.icon);
                self.painter.rect_filled(all, 0.0, color.gamma_multiply(0.1));
            }
            if r.dragged_by(PointerButton::Primary) {
                let d = r.drag_delta();
                let (dx, dy) = (f64::from(d.x) * self.x.per_point(), f64::from(d.y) * self.y.per_point());
                for end in 0..2 {
                    x[end] += if h.x[end] { dx } else { 0.0 };
                    y[end] += if h.y[end] { dy } else { 0.0 };
                }
            }
        }
        let all = Rect::from_two_pos(self.at(x[0], y[0]), self.at(x[1], y[1]));
        self.painter.rect_stroke(all, 0.0, Stroke::new(1.5, color), egui::StrokeKind::Middle);
        self.painter.circle_filled(all.center(), 3.0, color);
    }
    /// A point to move. True when it moved.
    pub fn drag_point(&mut self, name: &str, at: &mut (f64, f64), color: Color32) -> bool {
        if !(self.x.view.contains(at.0) && self.y.view.contains(at.1)) {
            return false;
        }
        let p = self.at(at.0, at.1);
        let id = self.id.with(name);
        let sense = if self.locked { Sense::hover() } else { Sense::drag() };
        let r = self.ui.interact(Rect::from_center_size(p, Vec2::splat(14.0)), id, sense);
        if r.hovered() || r.dragged() {
            self.ui.set_cursor_icon(CursorIcon::Move);
        }
        self.painter.circle_filled(p, 5.0, color);
        self.painter.circle_stroke(p, 5.0, Stroke::new(1.0, Color32::BLACK));
        if let (true, Some(to)) = (r.dragged_by(PointerButton::Primary), r.interact_pointer_pos()) {
            let to = self.rect.clamp(to);
            *at = (self.x.data(to.x), self.y.data(to.y));
            return r.drag_delta() != Vec2::ZERO;
        }
        false
    }

    fn boxed(&self, painter: &egui::Painter, at: Pos2, align: Align2, text: &str, fill: Color32) {
        let ink = if fill.intensity() > 0.5 { Color32::BLACK } else { Color32::WHITE };
        let text = painter.layout_no_wrap(text.to_owned(), font(self.ui), ink);
        let around = align.anchor_size(at, text.size() + vec2(6.0, 2.0));
        painter.rect_filled(around, 2.0, fill);
        painter.galley(around.min + vec2(3.0, 1.0), text, ink);
    }
    /// A name on an axis.
    pub fn tag_x(&self, x: f64, color: Color32, text: &str) {
        if self.x.view.contains(x) {
            let at = pos2(self.x.screen(x), self.rect.bottom() + 1.0);
            self.boxed(&self.outside, at, Align2::CENTER_TOP, text, color.to_opaque());
        }
    }
    pub fn tag_y(&self, y: f64, color: Color32, text: &str) {
        if self.y.view.contains(y) {
            let at = pos2(self.rect.left() - 1.0, self.y.screen(y));
            self.boxed(&self.outside, at, Align2::RIGHT_CENTER, text, color.to_opaque());
        }
    }
    /// A text beside a point, inside the plot.
    pub fn note(&self, x: f64, y: f64, color: Color32, text: &str) {
        let size = self.painter.layout_no_wrap(text.to_owned(), font(self.ui), color).size() + vec2(6.0, 2.0);
        let room = Rect::from_min_max(self.rect.min, (self.rect.max - size).max(self.rect.min));
        let at = room.clamp(self.at(x, y) + vec2(10.0, -10.0 - size.y));
        self.boxed(&self.painter, at, Align2::LEFT_TOP, text, color.to_opaque());
    }
}
