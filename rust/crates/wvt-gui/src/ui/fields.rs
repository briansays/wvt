//! The controls that the windows share, and the look of the program.
use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{
    vec2, Button, Color32, ComboBox, CornerRadius, DragValue, FontData, FontFamily, FontId, Key, Popup,
    PopupCloseBehavior, Pos2, Response, RichText, Stroke, TextEdit, TextStyle, Ui,
};
use wvt_common::num::{fmt_si, parse_si};
use wvt_io::container::{BlueLayout, FileContainer};

use crate::plot::em;

pub const WARN: Color32 = Color32::from_rgb(255, 204, 77);
pub const ERROR: Color32 = Color32::from_rgb(255, 107, 92);
pub const GOOD: Color32 = Color32::from_rgb(128, 230, 128);

/// The height of a line in `style`, for what is placed before the fonts are there.
pub const LINE: f32 = 15.0;

pub fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let roboto = include_bytes!("../../../../../third_party/imgui/misc/fonts/Roboto-Medium.ttf");
    fonts.font_data.insert("roboto".into(), FontData::from_static(roboto).into());
    // The fonts of egui follow: they have the symbols.
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "roboto".into());
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    let gray = |v: [f32; 3]| Color32::from_rgb((v[0] * 255.0) as u8, (v[1] * 255.0) as u8, (v[2] * 255.0) as u8);
    let window = gray([0.09, 0.10, 0.11]);
    let field = gray([0.16, 0.18, 0.20]);
    let border = Stroke::new(1.0, gray([0.40, 0.42, 0.46]));
    ctx.all_styles_mut(|s| {
        // Windows and menus are there at once, also for a screenshot.
        s.animation_time = 0.0;
        for font in s.text_styles.values_mut() {
            // Lines of 15 points in Roboto.
            *font = FontId::new(12.8, font.family.clone());
        }
        s.text_styles.insert(TextStyle::Small, FontId::proportional(11.5));
        s.spacing.item_spacing = vec2(6.0, 4.0);
        s.spacing.button_padding = vec2(5.0, 2.0);
        s.spacing.interact_size.y = 21.0;
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        let v = &mut s.visuals;
        (v.panel_fill, v.window_fill, v.extreme_bg_color) = (window, window, field);
        v.window_stroke = border;
        // Secondary text: 6.6:1 on the window (WCAG 1.4.3).
        v.weak_text_color = Some(gray([0.62, 0.62, 0.62]));
        v.selection.bg_fill = gray([0.20, 0.36, 0.56]);
        let w = &mut v.widgets;
        let button = |fill: Color32| (fill, fill, border, CornerRadius::same(3));
        (w.inactive.bg_fill, w.inactive.weak_bg_fill, w.inactive.bg_stroke, w.inactive.corner_radius) =
            button(gray([0.20, 0.26, 0.34]));
        (w.hovered.bg_fill, w.hovered.weak_bg_fill, w.hovered.bg_stroke, w.hovered.corner_radius) =
            button(gray([0.26, 0.38, 0.52]));
        (w.active.bg_fill, w.active.weak_bg_fill, w.active.bg_stroke, w.active.corner_radius) =
            button(gray([0.30, 0.46, 0.64]));
        (w.open.bg_fill, w.open.weak_bg_fill, w.open.bg_stroke, w.open.corner_radius) =
            button(gray([0.24, 0.34, 0.46]));
        for state in [&mut w.inactive, &mut w.noninteractive] {
            state.fg_stroke.color = Color32::from_gray(235);
        }
    });
}

/// The width of a field for so many characters.
pub fn width(ui: &Ui, chars: f32) -> f32 {
    em(ui) * chars * 0.55 + 10.0
}

/// In a row that wraps: goes to the next line when `width` more does not fit.
pub fn room(ui: &mut Ui, width: f32) {
    if ui.available_size_before_wrap().x < width {
        ui.end_row();
    }
}
/// A label that stays with its field.
pub fn label(ui: &mut Ui, text: &str, field: f32) {
    let text_width = crate::plot::text_width(ui, text);
    room(ui, text_width + field + 12.0);
    ui.add_space(4.0);
    ui.label(text);
}

/// A field for a number with an SI prefix. It applies on Enter, or when the focus leaves;
/// Escape puts the old value back. An empty field (with `hint`) is `None`.
fn si(ui: &mut Ui, name: &str, v: Option<f64>, unit: &str, width: f32, hint: &str) -> Option<Option<f64>> {
    let id = ui.make_persistent_id(name);
    let shown = v.map_or(String::new(), |v| fmt_si(v, unit, 9));
    // The text at the start, and now.
    let (first, mut text) =
        ui.data(|d| d.get_temp::<(String, String)>(id)).unwrap_or_else(|| (shown.clone(), shown.clone()));
    let edit = TextEdit::singleline(&mut text).id(id).desired_width(width - 8.0).hint_text(hint).char_limit(63);
    let r = ui.add(edit);
    if r.gained_focus() {
        let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
        let all = CCursorRange::two(CCursor::new(0), CCursor::new(text.chars().count()));
        state.cursor.set_char_range(Some(all));
        state.store(ui.ctx(), id);
    }
    if !r.lost_focus() {
        if r.has_focus() {
            ui.data_mut(|d| d.insert_temp(id, (first, text)));
        }
        return None;
    }
    ui.data_mut(|d| d.remove::<(String, String)>(id));
    if text == first || ui.input(|i| i.key_pressed(Key::Escape)) {
        return None;
    }
    let new = if text.trim().is_empty() { None } else { Some(parse_si(text.as_bytes())?) };
    (new != v).then_some(new)
}
/// The new value.
pub fn si_field(ui: &mut Ui, name: &str, v: f64, unit: &str, chars: f32, tip: &str) -> Option<f64> {
    let width = width(ui, chars);
    ui.scope(|ui| si(ui, name, Some(v), unit, width, "").flatten()).tip(tip)
}
/// A value that can be unset: negative, and an empty field.
pub fn si_optional(ui: &mut Ui, name: &str, v: f64, unit: &str, chars: f32, hint: &str, tip: &str) -> Option<f64> {
    let width = width(ui, chars);
    let v = (v >= 0.0).then_some(v);
    ui.scope(|ui| si(ui, name, v, unit, width, hint).map(|v| v.filter(|v| *v >= 0.0).unwrap_or(-1.0))).tip(tip)
}
trait Tip<T> {
    fn tip(self, text: &str) -> T;
}
impl<T> Tip<T> for egui::InnerResponse<T> {
    fn tip(self, text: &str) -> T {
        if !text.is_empty() {
            self.response.on_hover_text(text);
        }
        self.inner
    }
}

/// A number to type or to drag. True when it changed.
pub fn number<N: egui::emath::Numeric>(ui: &mut Ui, v: &mut N, range: std::ops::RangeInclusive<N>, speed: f64) -> bool {
    let field = DragValue::new(v).range(range).speed(speed).update_while_editing(false).max_decimals(1);
    ui.add(field.custom_formatter(|v, _| wvt_common::num::fmt_g(v, 9))).changed()
}

/// A list of choices. True when the value changed.
pub fn choose<T: PartialEq + Copy>(
    ui: &mut Ui,
    name: &str,
    v: &mut T,
    chars: f32,
    all: impl IntoIterator<Item = (T, String)>,
) -> bool {
    let before = *v;
    let all: Vec<(T, String)> = all.into_iter().collect();
    let now = all.iter().find(|a| a.0 == *v).map_or(String::new(), |a| a.1.clone());
    combo(ui, name, &now, chars, |ui| {
        for (value, text) in all {
            ui.selectable_value(v, value, text);
        }
    });
    *v != before
}
fn list_box<'a>(ui: &Ui, name: &str, now: &'a str, chars: f32) -> ComboBox<'a> {
    ComboBox::from_id_salt(name).selected_text(now).width(width(ui, chars)).height(em(ui) * 24.0)
}
/// A click in the list closes it.
pub fn combo(ui: &mut Ui, name: &str, now: &str, chars: f32, list: impl FnOnce(&mut Ui)) -> Response {
    list_box(ui, name, now, chars).show_ui(ui, list).response
}
/// A list with fields in it: `list` closes it with `Ui::close`, or a click beside it.
pub fn combo_form(ui: &mut Ui, name: &str, now: &str, chars: f32, list: impl FnOnce(&mut Ui)) -> Response {
    let combo = list_box(ui, name, now, chars).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    combo.show_ui(ui, list).response
}

/// The gear, and the options that it opens. They stay open until a click beside them, also while
/// a list in them is open.
pub fn options(ui: &mut Ui, tip: &str, open: bool, form: impl FnOnce(&mut Ui)) {
    let gear = ui.add(Button::new("").min_size(vec2(21.0, 21.0))).on_hover_text(tip);
    draw_gear(ui, gear.rect.center(), ui.style().interact(&gear).fg_stroke.color);
    // egui has one popup open at a time: a list in the options would close them. So they keep
    // their own state.
    #[derive(Clone, Copy, Default)]
    struct State {
        open: bool,
        /// A list was open: a click closes only that.
        list: bool,
    }
    let id = gear.id.with("options");
    let mut state: State = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let before = state.open;
    state.open = (state.open != gear.clicked()) || open;
    if state.open {
        let popup = Popup::from_response(&gear).id(id).open_bool(&mut state.open);
        let shown = popup.close_behavior(PopupCloseBehavior::IgnoreClicks).show(|ui| {
            egui::Grid::new("form").num_columns(2).spacing(vec2(12.0, 6.0)).show(ui, form);
        });
        let beside = shown.is_some_and(|s| s.response.clicked_elsewhere());
        state.open &= !(beside && before && !state.list);
    }
    state.list = Popup::is_any_open(ui.ctx());
    ui.data_mut(|d| d.insert_temp(id, state));
}
/// The font has none: a ring with 8 teeth.
fn draw_gear(ui: &Ui, at: Pos2, color: Color32) {
    let ring = em(ui) * 0.27;
    ui.painter().circle_stroke(at, ring, Stroke::new(2.4, color));
    for k in 0..8 {
        let way = egui::Vec2::angled(k as f32 * std::f32::consts::TAU / 8.0);
        ui.painter().line_segment([at + way * ring, at + way * ring * 1.75], Stroke::new(2.2, color));
    }
}
/// A line of the options.
pub fn row<R>(ui: &mut Ui, name: &str, tip: &str, field: impl FnOnce(&mut Ui) -> R) -> R {
    let label = ui.label(name);
    if !tip.is_empty() {
        label.on_hover_text(tip);
    }
    let r = ui.horizontal(field).inner;
    ui.end_row();
    r
}

/// The rows for the type of an output file. `tips`: of SigMF and of raw.
pub fn container_rows(ui: &mut Ui, name: &str, c: &mut FileContainer, blue: &mut BlueLayout, tips: [&str; 2]) {
    const BLUE: &str = "BLUE (X-Midas, NeXtMidas, REDHAWK): one .tmp file, a 512-byte header with the rate,\n\
                        format and start time, and keywords after the samples (RF_FREQ, source, gaps).\n\
                        cu8 is written as ci8 (minus 128). No retunes or annotations.";
    row(ui, name, "", |ui| {
        let all = [(FileContainer::SigMf, tips[0]), (FileContainer::Blue, BLUE), (FileContainer::Raw, tips[1])];
        for (value, tip) in all {
            ui.radio_value(c, value, value.label()).on_hover_text(tip);
        }
    });
    if *c != FileContainer::Blue {
        return;
    }
    row(ui, "BLUE type", "", |ui| {
        // The size of a frame stays while type 1000 is on.
        let id = ui.make_persistent_id("frame");
        let mut n = match *blue {
            BlueLayout::Frames(n) => n,
            BlueLayout::Stream => ui.data(|d| d.get_temp(id)).unwrap_or(1024),
        };
        let mut framed = *blue != BlueLayout::Stream;
        ui.radio_value(&mut framed, false, "1000").on_hover_text("One stream of samples (what most tools expect)");
        let tip = "The same samples in frames of a fixed size (subsize)";
        ui.radio_value(&mut framed, true, "2000").on_hover_text(tip);
        if framed {
            number(ui, &mut n, 1..=BlueLayout::MAX_FRAME, 1.0);
            ui.label("samples per frame");
        }
        ui.data_mut(|d| d.insert_temp(id, n));
        *blue = if framed { BlueLayout::Frames(n) } else { BlueLayout::Stream };
    });
}

/// "/a/b/...name.sigmf-data": shorter in the middle, a little more of the end.
pub fn elided(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.into();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |keep: usize| {
        let head = keep * 2 / 5;
        let (a, b) = (&chars[..head], &chars[chars.len() - (keep - head)..]);
        a.iter().chain(&['.', '.', '.']).chain(b).collect::<String>()
    };
    // The longest one that fits.
    let (mut fits, mut over) = (0, chars.len());
    while over - fits > 1 {
        let keep = (fits + over) / 2;
        if measure(&cut(keep)) <= width {
            fits = keep;
        } else {
            over = keep;
        }
    }
    cut(fits)
}
pub fn elided_label(ui: &mut Ui, text: &str, width: f32) {
    let shown = elided(text, width, |t| crate::plot::text_width(ui, t));
    let r = ui.label(&shown);
    if shown != text {
        r.on_hover_text(text);
    }
}

pub fn weak(text: impl Into<String>) -> RichText {
    RichText::new(text).weak()
}

/// An item of a menu that switches something.
pub fn toggle(ui: &mut Ui, on: &mut bool, name: &str, key: &str, tip: &str) {
    let r = ui.add(Button::new(format!("     {name}")).shortcut_text(key));
    if *on {
        let at = |x: f32, y: f32| r.rect.left_center() + vec2(x, y) * em(ui);
        let mark = vec![at(0.35, 0.0), at(0.6, 0.27), at(1.05, -0.3)];
        ui.painter().line(mark, Stroke::new(2.0, ui.style().interact(&r).fg_stroke.color));
    }
    if r.clicked() {
        *on = !*on;
    }
    if !tip.is_empty() {
        r.on_hover_text(tip);
    }
}
pub fn item(ui: &mut Ui, enabled: bool, name: &str, key: &str, tip: &str) -> bool {
    let r = ui.add_enabled(enabled, Button::new(format!("     {name}")).shortcut_text(key));
    let clicked = r.clicked();
    if !tip.is_empty() {
        r.on_hover_text(tip);
    }
    clicked
}

#[cfg(test)]
#[test]
fn elide() {
    let measure = |s: &str| s.chars().count() as f32;
    assert_eq!(elided("short", 10.0, measure), "short");
    assert_eq!(elided("/data/recordings/cap.sigmf-data", 20.0, measure), "/data/....sigmf-data");
    assert_eq!(elided("äöüäöüäöüäöü", 8.0, measure), "äö...äöü");
    assert_eq!(elided("anything", 1.0, measure), "...");
}
