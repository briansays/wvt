//! The windows over the viewer: the snapshots, the session, the keys, and about wvt.
use bstr::{BStr, BString, ByteSlice};
use egui::{Button, Checkbox, Color32, ColorImage, Context, Grid, Modal, Rect, TextEdit, TextureHandle, Ui, Window};
use wvt_common::{log_error, log_info, os};
use wvt_io::session;
use wvt_io::snapshot::{self, RgbImage, SnapPlot, SnapRect};

use super::fields::{weak, ERROR, GOOD, WARN};
use super::App;
use crate::dialogs;
use crate::plot::{em, Plot};

/// Where a plot is on the screen, and the part of the window that shows it.
#[derive(Debug, Clone, Copy)]
pub struct Area {
    all: Rect,
    clip: Rect,
}
impl Area {
    pub(super) fn shown(self) -> Rect {
        self.all.intersect(self.clip)
    }
}

/// Plot snapshots (issue #13). A picture is taken two frames after Export, with the pointer
/// hidden: the crosshair of the plots is one frame behind.
pub struct Snapshots {
    pub open: bool,
    pub selected: [bool; SnapPlot::ALL.len()],
    pub folder: String,
    error: String,
    countdown: u32,
    /// Of this frame.
    pub areas: [Option<Area>; SnapPlot::ALL.len()],
    message: Option<(String, f64)>,
    /// The plots inside their axes.
    #[cfg(test)]
    pub insides: [Rect; SnapPlot::ALL.len()],
}
impl Snapshots {
    pub fn new(folder: &BStr) -> Snapshots {
        Snapshots {
            open: false,
            selected: [true; SnapPlot::ALL.len()],
            folder: folder.to_str_lossy().into_owned(),
            error: String::new(),
            countdown: 0,
            areas: Default::default(),
            message: None,
            #[cfg(test)]
            insides: [Rect::ZERO; SnapPlot::ALL.len()],
        }
    }
    /// `top`: where its header starts.
    pub fn note_plot(&mut self, p: SnapPlot, plot: &Plot, top: Option<f32>) {
        self.note(p, plot.outer.with_min_y(top.unwrap_or(plot.outer.top())), plot.ui.clip_rect());
        #[cfg(test)]
        {
            self.insides[p as usize] = plot.rect;
        }
    }
    pub fn note(&mut self, p: SnapPlot, all: Rect, clip: Rect) {
        self.areas[p as usize] = Some(Area { all, clip });
    }
    pub fn extend(&mut self, p: SnapPlot, more: Rect) {
        if let Some(a) = &mut self.areas[p as usize] {
            a.all = a.all.union(more);
        }
    }
    fn visible(&self, p: SnapPlot) -> Option<Area> {
        self.areas[p as usize].filter(|a| a.shown().is_positive())
    }
    pub fn message(&self, now: f64) -> Option<&str> {
        self.message.as_ref().filter(|m| now < m.1).map(|m| m.0.as_str())
    }
    /// While it is true, the plots must not see the pointer.
    pub fn hides_pointer(&self) -> bool {
        self.countdown > 0
    }
    pub fn export(&mut self) {
        self.error.clear();
        match os::make_dirs(&os::expand_home(self.folder.as_bytes())) {
            Ok(()) => (self.countdown, self.open) = (3, false),
            Err(e) => self.error = e,
        }
    }
    /// After each frame. True: `save` wants this one.
    pub fn due(&mut self) -> bool {
        let last = self.countdown == 1;
        self.countdown = self.countdown.saturating_sub(1);
        last
    }

    /// `scale`: pixels per point of the frame.
    pub fn save(&mut self, frame: &RgbImage, areas: &[Option<Area>], scale: f32, recording: &BStr, now: f64) {
        let (dir, base) = (os::expand_home(self.folder.as_bytes()), snapshot::base(recording));
        let mut n = snapshot::next_index(&dir, &base);
        let mut saved: Vec<&str> = Vec::new();
        let (mut error, mut retries) = (None, 0);
        let wanted: Vec<(SnapPlot, Rect)> = SnapPlot::ALL
            .into_iter()
            .zip(areas)
            .filter(|(p, _)| self.selected[*p as usize])
            .filter_map(|(p, a)| Some((p, a.map(Area::shown).filter(|r| r.is_positive())?)))
            .collect();
        let mut k = 0;
        while let Some((p, r)) = wanted.get(k) {
            let (lo, hi) = (|v: f32| (v * scale).floor() as i32, |v: f32| (v * scale).ceil() as i32);
            let image = frame.crop(SnapRect { x0: lo(r.min.x), y0: lo(r.min.y), x1: hi(r.max.x), y1: hi(r.max.y) });
            let path = snapshot::path(&dir, &base, *p, n);
            match snapshot::write_png(&path, &image) {
                Ok(()) => {
                    log_info!("app", "snapshot {path} written ({}x{})", image.w, image.h);
                    saved.push(p.name());
                }
                // Another wvt took the number: the next free one.
                Err(e) if e.exists && saved.is_empty() && retries < 10 => {
                    retries += 1;
                    n = snapshot::next_index(&dir, &base);
                    k = 0;
                    continue;
                }
                Err(e) => {
                    log_error!("app", "snapshot {}: {}", p.name(), e.message);
                    error.get_or_insert(e.message);
                }
            }
            k += 1;
        }
        let text = match error {
            Some(e) => format!("Snapshot failed: {e}"),
            None => format!(
                "Saved {} {} ({}) as {base}_capture_<plot>_{n}.png in {}",
                saved.len(),
                if saved.len() == 1 { "plot" } else { "plots" },
                saved.join(", "),
                self.folder
            ),
        };
        self.message = Some((text, now + 8.0));
    }

    fn window(&mut self, ctx: &Context, recording: &BStr, dialogs: bool) {
        if !self.open {
            return;
        }
        let closed = Modal::new(egui::Id::unique("snapshots")).show(ctx, |ui| {
            ui.heading("Save plot snapshots");
            ui.label("Plots to save, as they show on the screen:");
            let mut count = 0;
            for p in SnapPlot::ALL {
                let area = self.visible(p);
                let mut on = area.is_some() && self.selected[p as usize];
                ui.horizontal(|ui| {
                    let r = ui.add_enabled(area.is_some(), Checkbox::new(&mut on, p.label()));
                    if r.on_disabled_hover_text("Not on the screen: hidden, or not in this mode").changed() {
                        self.selected[p as usize] = on;
                    }
                    // A few pixels of the border do not count.
                    let near = em(ui) * 0.3;
                    let cut = |a: &Area| a.all.top() < a.clip.top() - near || a.all.bottom() > a.clip.bottom() + near;
                    if area.as_ref().is_some_and(cut) {
                        let tip = "Only the part on the screen is saved. Scroll the plots to show all of it.";
                        ui.colored_label(WARN, "partly hidden").on_hover_text(tip);
                    }
                });
                count += usize::from(on);
            }
            ui.horizontal(|ui| {
                for (name, on) in [("All", true), ("None", false)] {
                    if ui.small_button(name).clicked() {
                        self.selected = [on; SnapPlot::ALL.len()];
                    }
                }
            });
            ui.add_space(6.0);
            ui.label("Folder");
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut self.folder).desired_width(em(ui) * 26.0));
                let tip = "Choose the folder in a file browser";
                if dialogs && ui.button("Browse...").on_hover_text(tip).clicked() {
                    if let Some(f) = dialogs::pick_folder(self.folder.as_bytes()) {
                        self.folder = f.to_string();
                    }
                }
            });
            let base = snapshot::base(recording);
            let n = snapshot::next_index(&os::expand_home(self.folder.as_bytes()), &base);
            ui.label(weak(format!("Files: {base}_capture_<plot>_{n}.png")));
            if !self.error.is_empty() {
                ui.colored_label(ERROR, &self.error);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(count > 0, wide_button(ui, "Export")).clicked() {
                    self.export();
                }
                ui.add(wide_button(ui, "Cancel")).clicked()
            })
            .inner
        });
        if closed.inner || closed.should_close() {
            self.open = false;
            self.error.clear();
        }
    }
}

pub(super) fn wide_button(ui: &Ui, text: &'static str) -> Button<'static> {
    Button::new(text).min_size(egui::vec2(em(ui) * 6.0, 0.0))
}

#[derive(Default)]
pub struct SaveSession {
    open: bool,
    path: String,
    replace: bool,
    /// What happened, and whether it is an error.
    message: Option<(String, bool)>,
}
impl SaveSession {
    pub fn start(&mut self, recording: &BStr) {
        let path = session::default_path(recording).to_string();
        *self = SaveSession { open: true, path, ..Default::default() };
    }
}

impl App {
    pub(super) fn windows(&mut self, ctx: &Context) {
        let path = self.shown_path();
        self.snapshots.window(ctx, path.as_ref(), self.dialogs);
        self.session_window(ctx);
        if !self.live.on {
            self.export.window(ctx, &mut self.viewer, self.dialogs, self.audio.open, self.suppression.chosen());
            self.analysis.window(ctx, &mut self.viewer, &mut self.snapshots);
            if let Some(time) = self.suppression.window(ctx, &mut self.viewer) {
                self.export.open_suppressed(time, self.suppression.chosen().is_some(), &self.viewer);
            }
        }
        let live = self.live.on.then_some(&self.live);
        self.audio.window(ctx, &mut self.viewer, self.dialogs, live, self.siggen.open);
        let (v, live, dialogs) = (&mut self.viewer, &mut self.live, self.dialogs);
        self.siggen.window(ctx, &mut super::siggen::Around { v, live, dialogs });
        self.grant();
        help(ctx, &mut self.help_open);
        self.about_window(ctx);
    }

    fn session_window(&mut self, ctx: &Context) {
        let mut open = self.save_session.open;
        let mut close = false;
        Window::new("Save file session").open(&mut open).collapsible(false).show(ctx, |ui| {
            let s = &mut self.save_session;
            ui.set_width(em(ui) * 34.0);
            ui.label(
                "Saves the recording, its format, rate and segment, the view, the plot settings, the channel, the \
                 markers and the bookmarks. To open it again, use File > Open file... or type its path in the File \
                 box.",
            );
            ui.add_space(6.0);
            ui.label("File");
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut s.path).desired_width(em(ui) * 27.0));
                let tip = "Choose where to save the session in a file browser";
                if self.dialogs && ui.button("Browse...").on_hover_text(tip).clicked() {
                    if let Some(p) = dialogs::save_file(s.path.as_bytes()) {
                        (s.path, s.message) = (p.to_string(), None);
                    }
                }
            });
            ui.checkbox(&mut s.replace, "Replace an existing file");
            if let Some((text, failed)) = &s.message {
                ui.colored_label(if *failed { ERROR } else { GOOD }, text);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = self.viewer.file.is_some() && !s.path.is_empty();
                if ui.add_enabled(ready, wide_button(ui, "Save")).clicked() {
                    let path: BString = os::expand_home(s.path.as_bytes());
                    let windows = [self.analysis.to_json(&self.viewer), self.suppression.to_json()];
                    s.message = Some(match self.viewer.save_session(&path, s.replace, windows) {
                        Ok(()) => {
                            log_info!("app", "saved session {path}");
                            self.viewer.status = format!("Saved {path}");
                            (format!("Saved {path}"), false)
                        }
                        Err(e) => {
                            log_error!("app", "session not saved: {e}");
                            let hint = ": tick \"Replace an existing file\", or change the name";
                            (format!("{e}{}", if e.ends_with(" exists") { hint } else { "" }), true)
                        }
                    });
                }
                close = ui.add(wide_button(ui, "Close")).clicked();
            });
        });
        self.save_session.open = open && !close;
    }

    fn about_window(&mut self, ctx: &Context) {
        Window::new("About wvt").open(&mut self.about_open).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let side = em(ui) * 5.0;
                if let Some(picture) = avatar(ui) {
                    ui.add(egui::Image::new((picture.id(), egui::Vec2::splat(side))).corner_radius(side * 0.2));
                }
                ui.vertical(|ui| {
                    ui.add_space(side * 0.25);
                    ui.label("wvt - IQ waveform viewer");
                    ui.label(weak("github.com/briansays"));
                });
            });
            ui.separator();
            ui.label(format!("Build: {}", self.about.build));
            ui.label(format!("Renderer: {}", self.about.renderer));
            let g = wvt_gpu::info();
            ui.label(match (g.built, g.available) {
                (false, _) => "GPU: not built in (CPU only)".into(),
                (_, false) => format!("GPU ({}): not used, {}", g.backend, g.reason),
                _ => format!("GPU ({}): {}, {}", g.backend, g.name, g.version),
            });
            ui.label("egui and wgpu");
        });
    }
}

/// The picture of the project, read once.
fn avatar(ui: &Ui) -> Option<TextureHandle> {
    let id = egui::Id::unique("avatar");
    if let Some(known) = ui.data(|d| d.get_temp::<Option<TextureHandle>>(id)) {
        return known;
    }
    let decode = || {
        let file = include_bytes!("../../../../../assets/github-avatar.png");
        let mut r = png::Decoder::new(std::io::Cursor::new(&file[..])).read_info().ok()?;
        let mut px = vec![0; r.output_buffer_size()?];
        let info = r.next_frame(&mut px).ok()?;
        let size = [info.width as usize, info.height as usize];
        let rgb = info.color_type == png::ColorType::Rgb && info.bit_depth == png::BitDepth::Eight;
        rgb.then(|| ColorImage::from_rgb(size, &px[..size[0] * size[1] * 3]))
    };
    let picture = decode().map(|i| ui.ctx().load_texture("avatar", i, egui::TextureOptions::LINEAR));
    ui.data_mut(|d| d.insert_temp(id, picture.clone()));
    picture
}

const FILE_KEYS: [(&str, &str); 14] = [
    ("Left / Right", "Pan 10%"),
    ("PgUp / PgDn", "Back / forward one view"),
    ("Home / End", "Jump to the start / end"),
    ("+ / -", "Zoom in / out 2x"),
    ("A", "Show everything (the whole file or segment, full bandwidth)"),
    ("T", "Time markers"),
    ("Z", "Zoom to the time markers"),
    ("F", "Frequency markers"),
    ("M", "Put a point marker (P1, P2) at the pointer on a plot"),
    ("Shift+M", "Clear the point markers"),
    ("Shift+P", "Put a point marker on the strongest spectrum peak in view (again: the next peak)"),
    ("C", "Channel filter on / off"),
    ("B", "Bookmark the view"),
    ("Esc", "Cancel a region selection"),
];
const MOUSE: [(&str, &str); 10] = [
    ("Wheel", "Zoom the plot under the mouse (over an axis: that axis only)"),
    ("Drag", "Pan"),
    ("Right-drag", "Zoom to a box"),
    ("Double-click", "Fit the plot"),
    ("Ctrl+click", "Tune the channel (spectrum and waterfall)"),
    ("Shift+click", "Play audio from there (waterfall and time plots)"),
    ("Alt+click", "Put a point marker there (as M)"),
    ("Right-click", "Waterfall: export menu. Time plot: its options."),
    ("Overview strip", "Click to jump, drag the box to move, drag its edges to resize"),
    ("Snapshot...", "Status bar: save the plots as PNG files"),
];

fn help(ctx: &Context, open: &mut bool) {
    let everywhere = [
        ("Ctrl+E", "Export region window"),
        ("Ctrl+D", "Audio window"),
        ("Ctrl+Y", "Analysis window"),
        ("Ctrl+U", "Suppression window"),
        ("Ctrl+G", "Signal generator"),
        ("Ctrl+Q", "Quit"),
    ];
    let text = [
        ("Ctrl+C / Ctrl+X", "Copy / cut the selected text to the system clipboard"),
        ("Ctrl+V", "Paste from the system clipboard"),
        ("Ctrl+A", "Select all the text in the field"),
    ];
    Window::new("Keyboard and mouse").open(open).collapsible(false).resizable(false).show(ctx, |ui| {
        let table = |ui: &mut Ui, title: &str, rows: &[(&str, &str)]| {
            ui.strong(title);
            // The same width of the keys in every table, so that they line up.
            Grid::new(title).num_columns(2).striped(true).min_col_width(em(ui) * 7.0).show(ui, |ui| {
                for (key, what) in rows {
                    ui.label(*key);
                    ui.label(*what);
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
        };
        table(ui, "File", &FILE_KEYS);
        table(ui, "Everywhere", &everywhere);
        table(ui, "In a text field", &text);
        if cfg!(target_os = "macos") {
            ui.label(weak("Ctrl is the Command key here."));
        }
        table(ui, "Mouse", &MOUSE);
        ui.label(weak("Keys don't act while a text box has the focus."));
    });
}

/// `Color32` to 3 bytes per pixel.
pub fn rgb(image: &ColorImage) -> RgbImage {
    let px = image.pixels().iter().flat_map(|c: &Color32| [c.r(), c.g(), c.b()]).collect();
    let [w, h] = image.resolution();
    RgbImage { w, h, px }
}
