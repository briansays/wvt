//! A long table with rows to click: only the rows on the screen are made.
use egui::{
    pos2, vec2, Align, Align2, Color32, Layout, Rect, Role, ScrollArea, Sense, TextStyle, Ui, Vec2, WidgetInfo,
};

use crate::plot::em;

/// What a row can have besides its texts.
pub struct Extras<'a> {
    /// The color of a row that stands out.
    pub tint: &'a dyn Fn(usize) -> Option<Color32>,
    pub tip: &'a dyn Fn(usize) -> String,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Click {
    Once,
    Twice,
    /// With the right button.
    Menu,
}

/// Each column is as wide as the widest text that it showed. The row that was clicked, and
/// whether it was a double click. `cell` gives the text of a row and a column.
pub fn table(
    ui: &mut Ui,
    name: &str,
    size: Vec2,
    columns: &[&str],
    rows: usize,
    selected: Option<usize>,
    cell: impl Fn(usize, usize) -> String,
) -> Option<(usize, bool)> {
    let clicked = table_with(ui, name, size, columns, rows, selected, cell, None);
    clicked.filter(|c| c.1 != Click::Menu).map(|(row, how)| (row, how == Click::Twice))
}
#[allow(clippy::too_many_arguments)]
pub fn table_with(
    ui: &mut Ui,
    name: &str,
    size: Vec2,
    columns: &[&str],
    rows: usize,
    selected: Option<usize>,
    cell: impl Fn(usize, usize) -> String,
    more: Option<Extras>,
) -> Option<(usize, Click)> {
    let (em, font) = (em(ui), TextStyle::Body.resolve(ui.style()));
    let line = em * 1.27;
    let id = ui.make_persistent_id((name, "widths"));
    let widths = ui.data(|d| d.get_temp::<Vec<f32>>(id)).unwrap_or_else(|| vec![em * 2.0; columns.len()]);
    let mut wider = widths.clone();
    let mut clicked = None;
    let mut texts = |ui: &Ui, row: Rect, text: &dyn Fn(usize) -> String, color| {
        let mut left = row.left();
        for (k, width) in widths.iter().enumerate() {
            let place = Rect::from_min_size(pos2(left, row.top()), vec2(*width, row.height()));
            let p = ui.painter().with_clip_rect(place.intersect(ui.clip_rect()));
            let drawn =
                p.text(place.left_center() + vec2(em * 0.3, 0.0), Align2::LEFT_CENTER, text(k), font.clone(), color);
            wider[k] = wider[k].max((drawn.width() + em * 0.6).ceil());
            left += width;
        }
    };
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        ui.set_min_size(size);
        ScrollArea::horizontal().id_salt(name).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let all = widths.iter().sum::<f32>();
            // The bar of the rows is beside the last column, not over it.
            let width = (all + ui.spacing().scroll.allocated_width()).max(ui.available_width());
            let (head, _) = ui.allocate_exact_size(vec2(width, line), Sense::hover());
            ui.painter().rect_filled(head, 0.0, ui.visuals().widgets.inactive.weak_bg_fill);
            texts(ui, head, &|k| columns[k].to_string(), ui.visuals().strong_text_color());
            ScrollArea::vertical().id_salt("rows").auto_shrink([false, false]).show_rows(ui, line, rows, |ui, seen| {
                // Without the scroll bar.
                let width = all.max(ui.available_width());
                for row in seen {
                    let (place, r) = ui.allocate_exact_size(vec2(width, line), Sense::click());
                    let on = selected == Some(row);
                    r.widget_info(|| WidgetInfo::selected(Role::Row, true, on, cell(row, 0)));
                    let v = ui.visuals();
                    let back = match (on, r.hovered() || r.has_focus()) {
                        (true, _) => v.selection.bg_fill,
                        (false, true) => v.widgets.hovered.weak_bg_fill,
                        _ if row % 2 == 1 => v.faint_bg_color,
                        _ => Color32::TRANSPARENT,
                    };
                    ui.painter().rect_filled(place, 0.0, back);
                    if let Some(tint) = more.as_ref().and_then(|m| (m.tint)(row)) {
                        ui.painter().rect_filled(place, 0.0, tint);
                    }
                    texts(ui, place, &|k| cell(row, k), v.text_color());
                    if r.clicked() {
                        clicked = Some((row, if r.double_clicked() { Click::Twice } else { Click::Once }));
                    } else if r.secondary_clicked() {
                        clicked = Some((row, Click::Menu));
                    }
                    if let Some(m) = &more {
                        r.on_hover_ui(|ui| drop(ui.label((m.tip)(row))));
                    }
                }
            });
        });
    });
    if wider != widths {
        ui.data_mut(|d| d.insert_temp(id, wider));
        ui.ctx().request_repaint();
    }
    clicked
}
