//! A plot on the painter of egui, with the interactions that wvt uses of ImPlot: drag to pan,
//! wheel to zoom at the pointer, right-drag for a box, double click to fit; on an axis, only
//! that axis. Two plots are linked when they borrow the same view.
use egui::{pos2, vec2, Color32, CursorIcon, FontId, Id, PointerButton, Pos2, Rect, Sense, Stroke, Ui, Vec2};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub min: f64,
    pub max: f64,
}
impl View {
    pub fn new(min: f64, max: f64) -> View {
        View { min, max }
    }
    pub fn span(self) -> f64 {
        self.max - self.min
    }
    /// Zooms around `at`: a factor below 1 shows less.
    fn zoom(self, at: f64, factor: f64) -> View {
        View { min: at + (self.min - at) * factor, max: at + (self.max - at) * factor }
    }
    fn shift(self, d: f64) -> View {
        View { min: self.min + d, max: self.max + d }
    }
    /// Inside `limits`: a pan keeps its span and stops at the edge.
    fn inside(self, limits: View) -> View {
        let least = limits.span() * 1e-9;
        let mid = (self.min + self.max) / 2.0;
        let v = if self.span() < least { View::new(mid - least / 2.0, mid + least / 2.0) } else { self };
        if v.span() >= limits.span() {
            limits
        } else if v.min < limits.min {
            v.shift(limits.min - v.min)
        } else if v.max > limits.max {
            v.shift(limits.max - v.max)
        } else {
            v
        }
    }
}

pub struct Axis<'a> {
    pub view: &'a mut View,
    /// What a double click shows.
    pub fit: View,
    pub limits: View,
    /// The y axis: small values at the top.
    pub inverted: bool,
    /// The text of a tick, for a value and the step between ticks.
    pub format: fn(f64, f64) -> String,
}

/// Data to screen.
#[derive(Clone, Copy)]
struct Map {
    view: View,
    from: f32,
    to: f32,
}
impl Map {
    fn screen(self, v: f64) -> f32 {
        (f64::from(self.from) + (v - self.view.min) / self.view.span() * f64::from(self.to - self.from)) as f32
    }
    fn data(self, p: f32) -> f64 {
        self.view.min + f64::from(p - self.from) / f64::from(self.to - self.from) * self.view.span()
    }
    fn per_point(self) -> f64 {
        self.view.span() / f64::from(self.to - self.from)
    }
}

pub struct PlotUi<'a> {
    pub ui: &'a mut Ui,
    painter: egui::Painter,
    pub rect: Rect,
    x: Map,
    y: Map,
    id: Id,
    /// The pointer over the plot, in data coordinates.
    pub pointer: Option<(f64, f64)>,
    pub ctrl_click: Option<(f64, f64)>,
}

/// 1, 2 or 5 times a power of ten, so that a tick has at least `room` points.
fn tick_step(m: Map, room: f32) -> f64 {
    let least = (m.per_point().abs() * f64::from(room)).max(f64::MIN_POSITIVE);
    let power = 10f64.powf(least.log10().floor());
    [1.0, 2.0, 5.0].into_iter().map(|k| k * power).find(|s| *s >= least).unwrap_or(10.0 * power)
}
fn ticks(view: View, step: f64) -> impl Iterator<Item = f64> {
    let first = (view.min / step).ceil() as i64;
    let last = (view.max / step).floor() as i64;
    (first..=last.min(first + 200)).map(move |k| k as f64 * step)
}

pub fn plot(ui: &mut Ui, name: &str, size: Vec2, x: Axis, y: Axis, draw: impl FnOnce(&mut PlotUi)) {
    let id = ui.scope_id().with(name);
    let (outer, _) = ui.allocate_exact_size(size, Sense::hover());
    let font = FontId::proportional(12.0);
    let text_h = ui.fonts_mut(|f| f.row_height(&font));
    let rect = Rect::from_min_max(outer.min + vec2(text_h * 4.0, 4.0), outer.max - vec2(4.0, text_h + 6.0));

    let plot = ui.interact(rect, id, Sense::click_and_drag());
    let x_strip = Rect::from_min_max(rect.left_bottom(), outer.max);
    let y_strip = Rect::from_min_max(outer.min, rect.left_bottom());
    let on_x = ui.interact(x_strip, id.with("x"), Sense::click_and_drag());
    let on_y = ui.interact(y_strip, id.with("y"), Sense::click_and_drag());

    let x_map = |v: View| Map { view: v, from: rect.left(), to: rect.right() };
    let y_map = |v: View| match y.inverted {
        true => Map { view: v, from: rect.top(), to: rect.bottom() },
        false => Map { view: v, from: rect.bottom(), to: rect.top() },
    };
    let (mut vx, mut vy) = (*x.view, *y.view);

    // Before the drawing, so that the plot is never a frame behind the pointer.
    let (scroll, pinch, pointer) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta(), i.pointer.latest_pos()));
    for (r, does_x, does_y) in [(&plot, true, true), (&on_x, true, false), (&on_y, false, true)] {
        if r.dragged_by(PointerButton::Primary) {
            let d = r.drag_delta();
            if does_x {
                vx = vx.shift(-f64::from(d.x) * x_map(vx).per_point());
            }
            if does_y {
                vy = vy.shift(-f64::from(d.y) * y_map(vy).per_point());
            }
        }
        if let (true, Some(p)) = (r.hovered(), pointer) {
            // A notch of a wheel is 40 points, and one tenth of the span as in ImPlot.
            let factor = (-f64::from(scroll) / 40.0 * 0.0953).exp() / f64::from(pinch);
            if factor != 1.0 {
                if does_x {
                    vx = vx.zoom(x_map(vx).data(p.x), factor);
                }
                if does_y {
                    vy = vy.zoom(y_map(vy).data(p.y), factor);
                }
            }
        }
        if r.double_clicked() {
            if does_x {
                vx = x.fit;
            }
            if does_y {
                vy = y.fit;
            }
        }
    }
    // The box
    let mut zoom_box = None;
    let start = id.with("box");
    if plot.drag_started_by(PointerButton::Secondary) {
        if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(pointer) {
            ui.data_mut(|d| d.insert_temp(start, p));
        }
    }
    if let (Some(a), Some(b)) = (ui.data(|d| d.get_temp::<Pos2>(start)), pointer) {
        let area = Rect::from_two_pos(a, rect.clamp(b));
        if plot.dragged_by(PointerButton::Secondary) {
            zoom_box = Some(area);
        } else {
            ui.data_mut(|d| d.remove::<Pos2>(start));
            if area.width() > 4.0 && area.height() > 4.0 {
                let ends = |m: Map, a: f32, b: f32| {
                    let (a, b) = (m.data(a), m.data(b));
                    View::new(a.min(b), a.max(b))
                };
                vx = ends(x_map(vx), area.left(), area.right());
                vy = ends(y_map(vy), area.top(), area.bottom());
            }
        }
    }
    *x.view = vx.inside(x.limits);
    *y.view = vy.inside(y.limits);
    let (mx, my) = (x_map(*x.view), y_map(*y.view));

    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, Color32::from_rgb(12, 12, 16));
    let grid = Stroke::new(1.0, Color32::from_white_alpha(22));
    let label = ui.visuals().text_color();
    let step = tick_step(mx, text_h * 7.0);
    for v in ticks(mx.view, step) {
        let p = mx.screen(v);
        painter.vline(p, rect.y_range(), grid);
        let at = pos2(p, rect.bottom() + 3.0);
        painter.text(at, egui::Align2::CENTER_TOP, (x.format)(v, step), font.clone(), label);
    }
    let step = tick_step(my, text_h * 2.0);
    for v in ticks(my.view, step) {
        let p = my.screen(v);
        painter.hline(rect.x_range(), p, grid);
        let at = pos2(rect.left() - 4.0, p);
        painter.text(at, egui::Align2::RIGHT_CENTER, (y.format)(v, step), font.clone(), label);
    }

    let over = pointer.filter(|p| plot.hovered() && rect.contains(*p)).map(|p| (mx.data(p.x), my.data(p.y)));
    let ctrl = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
    let mut p = PlotUi {
        painter: painter.with_clip_rect(rect),
        ui,
        rect,
        x: mx,
        y: my,
        id,
        pointer: over,
        ctrl_click: over.filter(|_| ctrl && plot.clicked()),
    };
    draw(&mut p);
    if let Some(area) = zoom_box {
        painter.rect_filled(area, 0.0, Color32::from_rgba_unmultiplied(255, 255, 0, 30));
        painter.rect_stroke(area, 0.0, Stroke::new(1.0, Color32::YELLOW), egui::StrokeKind::Inside);
    }
}

impl PlotUi<'_> {
    pub fn vline(&self, x: f64, color: Color32) {
        self.painter.vline(self.x.screen(x), self.rect.y_range(), Stroke::new(1.0, color));
    }
    pub fn hline(&self, y: f64, color: Color32) {
        self.painter.hline(self.rect.x_range(), self.y.screen(y), Stroke::new(1.0, color));
    }
    pub fn rect(&self, x: View, y: View, fill: Color32) {
        self.painter.rect_filled(self.area(x, y), 0.0, fill);
    }
    fn area(&self, x: View, y: View) -> Rect {
        Rect::from_two_pos(
            pos2(self.x.screen(x.min), self.y.screen(y.min)),
            pos2(self.x.screen(x.max), self.y.screen(y.max)),
        )
    }
    /// Rows `v` (0 to 1) of a texture; `y.min` is at `v.min`.
    pub fn image(&self, texture: egui::TextureId, x: View, y: View, v: (f32, f32)) {
        let at = |x, y| pos2(self.x.screen(x), self.y.screen(y));
        let (a, b) = (at(x.min, y.min), at(x.max, y.max));
        let area = Rect::from_min_max(a.min(b), a.max(b));
        let (top, bottom) = if a.y <= b.y { v } else { (v.1, v.0) };
        let uv = Rect::from_min_max(pos2(0.0, top), pos2(1.0, bottom));
        self.painter.image(texture, area, uv, Color32::WHITE);
    }
    /// Values at `x0 + k * dx`. More points than the screen shows become the lowest and the
    /// highest one of each column, so no peak is lost.
    pub fn line(&self, x0: f64, dx: f64, values: &[f64], color: Color32) {
        let View { min, max } = self.x.view;
        let first = ((min - x0) / dx).floor().max(0.0) as usize;
        let last = (((max - x0) / dx).ceil().max(0.0) as usize + 1).min(values.len());
        if first >= last {
            return;
        }
        let shown = &values[first..last];
        let at = |k: usize, v: f64| pos2(self.x.screen(x0 + (first + k) as f64 * dx), self.y.screen(v));
        let columns = self.rect.width() * self.ui.pixels_per_point();
        let per = (shown.len() as f32 / columns.max(1.0)).floor() as usize;
        let points = if per < 3 {
            shown.iter().enumerate().map(|(k, v)| at(k, *v)).collect()
        } else {
            let ends = |(c, part): (usize, &[f64])| {
                let find = |better: fn(f64, f64) -> bool| {
                    (1..part.len()).fold(0, |best, k| if better(part[k], part[best]) { k } else { best })
                };
                let (lo, hi) = (find(|a, b| a < b), find(|a, b| a > b));
                [lo.min(hi), lo.max(hi)].map(|k| at(c * per + k, part[k]))
            };
            shown.chunks(per).enumerate().flat_map(ends).collect()
        };
        self.painter.line(points, Stroke::new(1.0, color));
    }
    /// A line to move with the mouse.
    pub fn drag_x(&mut self, name: &str, x: &mut f64, color: Color32) {
        let p = self.x.screen(*x);
        let grab = Rect::from_x_y_ranges(p - 4.0..=p + 4.0, self.rect.y_range()).intersect(self.rect);
        if grab.is_positive() {
            let r = self.ui.interact(grab, self.id.with(name), Sense::drag());
            if r.hovered() || r.dragged() {
                self.ui.set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            if r.dragged() {
                *x += f64::from(r.drag_delta().x) * self.x.per_point();
            }
        }
        self.painter.vline(self.x.screen(*x), self.rect.y_range(), Stroke::new(1.5, color));
    }
}
