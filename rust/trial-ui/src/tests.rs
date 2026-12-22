//! The interactions of the plot, with events in place of a mouse.
use egui::{pos2, vec2, Context, Event, Modifiers, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect};

use crate::plot::{plot, Axis, View};
use crate::waterfall::Waterfall;

const FIT: View = View { min: 0.0, max: 1000.0 };
const WIDE: View = View { min: -500.0, max: 1500.0 };

/// Two plots over each other with the same x axis, as the spectrum and the waterfall.
struct Two {
    ctx: Context,
    time: f64,
    x: View,
    y: [View; 2],
    marker: f64,
    rects: [Rect; 2],
    clicked: Option<(f64, f64)>,
}
impl Two {
    fn new() -> Two {
        let mut t = Two {
            ctx: Context::default(),
            time: 0.0,
            x: FIT,
            y: [FIT; 2],
            marker: 500.0,
            rects: [Rect::ZERO; 2],
            clicked: None,
        };
        t.frame(vec![]);
        t.frame(vec![]);
        t
    }
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let text = |v: f64, _: f64| format!("{v}");
        let ctx = self.ctx.clone();
        let mut out = ctx.run_ui(input, |ui| {
            for (k, name) in ["a", "b"].into_iter().enumerate() {
                let x = Axis { view: &mut self.x, fit: FIT, limits: WIDE, inverted: false, format: text };
                let y = Axis { view: &mut self.y[k], fit: FIT, limits: WIDE, inverted: k == 1, format: text };
                plot(ui, name, vec2(880.0, 300.0), x, y, |p| {
                    self.rects[k] = p.rect;
                    self.clicked = p.ctrl_click.or(self.clicked);
                    if k == 0 {
                        p.drag_x("m", &mut self.marker, egui::Color32::RED);
                    }
                });
            }
        });
        out.textures_delta.clear();
    }
    fn button(&mut self, at: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) {
        self.frame(vec![
            Event::ModifiersChanged(modifiers),
            Event::PointerMoved(at),
            Event::PointerButton { pos: at, button, pressed, modifiers },
        ]);
    }
    fn drag(&mut self, button: PointerButton, from: Pos2, to: Pos2) {
        self.frame(vec![Event::PointerMoved(from)]);
        self.button(from, button, true, Modifiers::NONE);
        for k in 1..=5 {
            self.frame(vec![Event::PointerMoved(from + (to - from) * (k as f32 / 5.0))]);
        }
        self.button(to, button, false, Modifiers::NONE);
        self.frame(vec![]);
    }
    /// A place in a plot, 0 to 1 from the top left.
    fn at(&self, k: usize, x: f32, y: f32) -> Pos2 {
        self.rects[k].min + self.rects[k].size() * vec2(x, y)
    }
    fn scroll(&mut self, at: Pos2, lines: f32) {
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        }]);
        for _ in 0..60 {
            self.frame(vec![]);
        }
    }
}
fn close(a: View, b: View) {
    assert!((a.min - b.min).abs() < 3.0 && (a.max - b.max).abs() < 3.0, "{a:?} is not {b:?}");
}

#[test]
fn pan() {
    let mut t = Two::new();
    let (from, to) = (t.at(1, 0.8, 0.5), t.at(1, 0.6, 0.4));
    t.drag(PointerButton::Primary, from, to);
    close(t.x, View::new(200.0, 1200.0)); // of both plots
    close(t.y[1], View::new(100.0, 1100.0)); // small values are at the top
    close(t.y[0], FIT);
    let to = t.at(1, -3.0, 0.4);
    t.drag(PointerButton::Primary, to + vec2(3.5 * t.rects[1].width(), 0.0), to);
    close(t.x, View::new(500.0, 1500.0)); // the end of the limits, with the same span
}

#[test]
fn wheel() {
    let mut t = Two::new();
    t.scroll(t.at(0, 0.25, 0.5), 5.0);
    let span = t.x.span();
    assert!((500.0..750.0).contains(&span), "{:?}", t.x);
    assert!((t.x.min + 0.25 * span - 250.0).abs() < 2.0, "the value at the pointer stays: {:?}", t.x);
    assert!(t.y[0].span() < 750.0 && t.y[1] == FIT);
    t.scroll(t.at(0, 0.5, 0.5), -40.0);
    assert_eq!(t.x, WIDE);
}

#[test]
fn one_axis() {
    let mut t = Two::new();
    let below = pos2(t.at(0, 0.5, 0.0).x, t.rects[0].bottom() + 8.0);
    t.scroll(below, 3.0);
    assert!(t.x.span() < 900.0 && t.y[0] == FIT);
    let left = pos2(t.rects[0].left() - 10.0, t.at(0, 0.0, 0.5).y);
    let x = t.x;
    t.scroll(left, 3.0);
    assert!(t.x == x && t.y[0].span() < 900.0);
}

#[test]
fn zoom_box_and_fit() {
    let mut t = Two::new();
    let (from, to) = (t.at(0, 0.6, 0.75), t.at(0, 0.2, 0.25));
    t.drag(PointerButton::Secondary, from, to);
    close(t.x, View::new(200.0, 600.0));
    close(t.y[0], View::new(250.0, 750.0));
    let at = t.at(0, 0.9, 0.5);
    for pressed in [true, false, true, false] {
        t.button(at, PointerButton::Primary, pressed, Modifiers::NONE);
    }
    assert_eq!((t.x, t.y[0]), (FIT, FIT));
}

/// A marker takes the drag from the plot, and a click with Ctrl sets the channel.
#[test]
fn marker_and_click() {
    let mut t = Two::new();
    let (from, to) = (t.at(0, 0.5, 0.5), t.at(0, 0.7, 0.5));
    t.drag(PointerButton::Primary, from, to);
    assert!((t.marker - 700.0).abs() < 3.0, "{}", t.marker);
    assert_eq!(t.x, FIT);
    let at = t.at(1, 0.3, 0.2);
    t.button(at, PointerButton::Primary, true, Modifiers::CTRL);
    t.button(at, PointerButton::Primary, false, Modifiers::CTRL);
    let (x, y) = t.clicked.unwrap();
    assert!((x - 300.0).abs() < 2.0 && (y - 200.0).abs() < 4.0, "{x} {y}");
}

#[test]
fn ring() {
    let ctx = Context::default();
    let mut w = Waterfall::new(&ctx, 2, 4, (-100.0, 0.0));
    let rows = |from: i32, n: i32| -> Vec<f32> { (from..from + n).flat_map(|k| [10f32.powi(-k); 2]).collect() };
    w.push(&rows(0, 3));
    assert_eq!((w.head, w.filled, w.at(0.0, 0.0), w.at(3.0, 0.0)), (3, 3, Some(-20.0), None));
    w.push(&rows(3, 3)); // over the end
    assert_eq!((w.head, w.filled), (2, 4));
    let ago = |k| w.at(f64::from(k), 1.0).unwrap().round();
    assert_eq!([ago(0), ago(1), ago(2), ago(3)], [-50.0, -40.0, -30.0, -20.0]);
    w.push(&rows(0, 9)); // more than the history
    assert_eq!((w.filled, w.at(0.0, 0.0).map(f32::round)), (4, Some(-80.0)));
}
