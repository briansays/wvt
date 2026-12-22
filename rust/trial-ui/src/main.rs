//! The trial of phase 5. `cargo run --release -- [--cols N] [--history N] [--rate N]
//! [--seconds S] [--offscreen] [--shot FILE]`
mod live_view;
mod offscreen;
mod plot;
#[cfg(test)]
mod tests;
mod waterfall;

use std::time::{Duration, Instant};

use live_view::LiveView;
use wvt_live::device::StreamConfig;
use wvt_live::live::{LiveEngine, LiveParams};

struct Window {
    view: LiveView,
    end: Option<Instant>,
}
impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.view.poll(ui.ctx());
        self.view.ui(ui);
        ui.ctx().request_repaint();
        if self.end.is_some_and(|e| Instant::now() > e) {
            println!("{} frames", self.view.frames);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            self.end = None;
        }
    }
}

pub fn view(cols: usize, history: usize, rows_per_sec: f64) -> Result<LiveView, String> {
    let mut live = LiveEngine::new(LiveParams { nfft: cols, max_cols: cols, rows_per_sec, ..Default::default() });
    live.start(&StreamConfig::default())?;
    Ok(LiveView::new(live, history))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let text = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let number = |name: &str, default: f64| text(name).and_then(|v| v.parse().ok()).unwrap_or(default);
    let seconds = number("--seconds", 0.0);
    let mut view =
        view(number("--cols", 2048.0) as usize, number("--history", 600.0) as usize, number("--rate", 30.0))?;
    let shot = text("--shot");
    if shot.is_some() || args.iter().any(|a| a == "--offscreen") {
        let mut o = offscreen::Offscreen::new([3200, 1900], 2.0)?;
        let mut all = Vec::new();
        let full = args.iter().any(|a| a == "--full");
        if full {
            while view.waterfall.is_none() {
                std::thread::sleep(Duration::from_millis(20));
                view.poll(&o.ctx.clone());
            }
            view.fill();
            o.frame(Vec::new(), |ui| view.ui(ui));
            for _ in 0..5 {
                let colors = view.recolor().unwrap_or_default();
                let t = o.frame(Vec::new(), |ui| view.ui(ui));
                println!("recolor of all rows: colors {colors:.1?}, submit {:.1?}, gpu {:.1?}", t.submit, t.gpu);
            }
        }
        let end = Instant::now() + Duration::from_secs_f64(seconds.max(3.0));
        while Instant::now() < end {
            let ctx = o.ctx.clone();
            let from = Instant::now();
            view.poll(&ctx);
            let poll = from.elapsed();
            let mut t = o.frame(Vec::new(), |ui| view.ui(ui));
            t.ui += poll;
            all.push(t);
            std::thread::sleep(Duration::from_millis(16).saturating_sub(from.elapsed()));
        }
        type Part = fn(&offscreen::Times) -> Duration;
        let parts: [(&str, Part); 4] =
            [("ui", |t| t.ui), ("tessellate", |t| t.tessellate), ("submit", |t| t.submit), ("gpu", |t| t.gpu)];
        for (name, part) in parts {
            let mut v: Vec<f64> = all.iter().skip(10).map(|t| part(t).as_secs_f64() * 1e3).collect();
            v.sort_by(f64::total_cmp);
            let at = |p: f64| v[(p * (v.len() - 1) as f64) as usize];
            println!("{name:10} median {:6.2} ms, 99 % {:6.2} ms, worst {:6.2} ms", at(0.5), at(0.99), at(1.0));
        }
        return shot.map_or(Ok(()), |f| o.png(&f));
    }
    let end = (seconds > 0.0).then(|| Instant::now() + Duration::from_secs_f64(seconds));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1600.0, 950.0]),
        ..Default::default()
    };
    eframe::run_native("wvt trial", options, Box::new(move |_| Ok(Box::new(Window { view, end }))))
        .map_err(|e| e.to_string())
}
