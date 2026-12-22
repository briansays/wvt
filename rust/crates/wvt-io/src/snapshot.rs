//! Plot snapshots (issue #13): PNG files of the plots as they show on the screen.
use bstr::{BStr, BString, ByteSlice};
use std::io::{self, BufWriter};
use wvt_common::os;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapPlot {
    Overview,
    Spectrum,
    Waterfall,
    Iq,
    Am,
    Fm,
    Pm,
    Analysis,
}

impl SnapPlot {
    pub const ALL: [SnapPlot; 8] =
        [Self::Overview, Self::Spectrum, Self::Waterfall, Self::Iq, Self::Am, Self::Fm, Self::Pm, Self::Analysis];
    /// The name in the file name.
    pub fn name(self) -> &'static str {
        ["overview", "spectrum", "waterfall", "iq", "am", "fm", "pm", "analysis"][self as usize]
    }
    /// The label in the window.
    pub fn label(self) -> &'static str {
        ["Overview strip", "Spectrum", "Waterfall", "I / Q", "AM", "FM", "PM", "Analysis (the open tab)"][self as usize]
    }
}

/// A frame in RGB, 3 bytes per pixel, the top row first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RgbImage {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

/// The pixels [x0, x1) x [y0, y1).
#[derive(Debug, Clone, Copy)]
pub struct SnapRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl RgbImage {
    /// The part inside `r`, clipped to the image. Empty if nothing is inside.
    pub fn crop(&self, r: SnapRect) -> RgbImage {
        let clip = |v: i32, max: usize| (v.max(0) as usize).min(max);
        let (x0, x1) = (clip(r.x0, self.w), clip(r.x1, self.w));
        let (y0, y1) = (clip(r.y0, self.h), clip(r.y1, self.h));
        if x1 <= x0 || y1 <= y0 || self.px.len() < self.w * self.h * 3 {
            return RgbImage::default();
        }
        let rows = self.px.chunks_exact(self.w * 3).take(y1).skip(y0);
        let px = rows.flat_map(|row| &row[x0 * 3..x1 * 3]).copied().collect();
        RgbImage { w: x1 - x0, h: y1 - y0, px }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PngError {
    /// The file was there before; it did not change (issue #47).
    pub exists: bool,
    pub message: String,
}

/// Creates `path` and writes the image as PNG. It never replaces a file.
pub fn write_png(path: &[u8], img: &RgbImage) -> Result<(), PngError> {
    let fail = |message: String| PngError { exists: false, message };
    if img.w == 0 || img.h == 0 || img.px.len() != img.w * img.h * 3 {
        return Err(fail("empty image".into()));
    }
    let name = BStr::new(path);
    let f = os::create_new(path).map_err(|e| PngError {
        exists: e.kind() == io::ErrorKind::AlreadyExists,
        message: format!("cannot create '{name}': {}", os::error_text(&e)),
    })?;
    let encode = || -> io::Result<()> {
        let mut out = BufWriter::new(f);
        let mut e = png::Encoder::new(&mut out, img.w as u32, img.h as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        // Slower, but the plots (large flat areas) get much smaller.
        e.set_compression(png::Compression::High);
        let mut w = e.write_header()?;
        w.write_image_data(&img.px)?;
        w.finish()?;
        os::close(out.into_inner().map_err(io::IntoInnerError::into_error)?)
    };
    encode().map_err(|e| {
        let _ = std::fs::remove_file(os::to_path(path));
        fail(format!("cannot write '{name}': {}", os::error_text(&e)))
    })
}

/// The recording's name without its folder and extension, or "live" without a file.
pub fn base(recording: &[u8]) -> BString {
    if recording.is_empty() {
        return "live".into();
    }
    let name = os::base_name(recording);
    for ext in [&b".sigmf-meta"[..], b".sigmf-data", b".sigmf"] {
        if let Some(stem) = name.strip_suffix(ext).filter(|s| !s.is_empty()) {
            return stem.into();
        }
    }
    match name.rfind_byte(b'.').filter(|&d| d > 0) {
        Some(dot) => name[..dot].into(),
        None if name.is_empty() => "capture".into(),
        None => name.into(),
    }
}

/// `<dir>/<base>_capture_<plot>_<n>.png`
pub fn path(dir: &[u8], base: &[u8], plot: SnapPlot, n: u32) -> BString {
    let mut name = base.to_vec();
    name.extend_from_slice(format!("_capture_{}_{n}.png", plot.name()).as_bytes());
    os::join(if dir.is_empty() { b"." } else { dir }, name)
}

/// The smallest n >= 1 that no plot of `base` in `dir` uses, so that one export gets one number.
pub fn next_index(dir: &[u8], base: &[u8]) -> u32 {
    let used = |n| SnapPlot::ALL.iter().any(|&p| os::to_path(&path(dir, base, p, n)).exists());
    (1..).find(|&n| !used(n)).unwrap_or(u32::MAX)
}

/// The port of tools/snapshot_check.cpp.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(base(b"/data/caps/cap_915MHz.sigmf-meta"), "cap_915MHz");
        assert_eq!(base(b"cap.sigmf-data"), "cap");
        assert_eq!(base(b"/x/gqrx_20261020_1_100000000_2400000_fc.raw"), "gqrx_20261020_1_100000000_2400000_fc");
        assert_eq!(base(b"/x/rec.v2.cf32"), "rec.v2");
        assert_eq!(base(b""), "live");
        assert_eq!(path(b"/tmp/a", b"cap", SnapPlot::Spectrum, 3), "/tmp/a/cap_capture_spectrum_3.png");
        assert_eq!(path(b"/tmp/a/", b"cap", SnapPlot::Iq, 1), "/tmp/a/cap_capture_iq_1.png");
    }

    #[test]
    fn numbering() {
        let t = tempfile::tempdir().unwrap();
        let dir = os::from_path(t.path());
        let touch = |p, n| std::fs::write(os::to_path(&path(&dir, b"cap", p, n)), "").unwrap();
        assert_eq!(next_index(&dir, b"cap"), 1);
        touch(SnapPlot::Waterfall, 1);
        assert_eq!(next_index(&dir, b"cap"), 2);
        touch(SnapPlot::Pm, 2);
        assert_eq!(next_index(&dir, b"cap"), 3);
        assert_eq!(next_index(&dir, b"other"), 1);
    }

    #[test]
    fn crop() {
        let px = (0..8u8).flat_map(|y| (0..10u8).flat_map(move |x| [x, y, 7])).collect();
        let src = RgbImage { w: 10, h: 8, px };
        let r = |x0, y0, x1, y1| src.crop(SnapRect { x0, y0, x1, y1 });
        let c = r(2, 3, 6, 5);
        assert_eq!((c.w, c.h), (4, 2));
        assert_eq!(c.px[..6], [2, 3, 7, 3, 3, 7]);
        assert_eq!(c.px[21..], [5, 4, 7]);
        let c = r(-5, -5, 3, 2);
        assert_eq!((c.w, c.h, c.px[0], c.px[1]), (3, 2, 0, 0));
        let c = r(8, 6, 50, 50);
        assert_eq!((c.w, c.h, c.px[0], c.px[1]), (2, 2, 8, 6));
        assert!(r(20, 0, 30, 5).px.is_empty());
    }

    #[test]
    fn png() {
        let t = tempfile::tempdir().unwrap();
        let dir = os::from_path(t.path());
        let img = RgbImage { w: 300, h: 120, px: (0..300 * 120 * 3).map(|i| (i / 3 % 251) as u8).collect() };
        let p = os::join(&dir, "t.png");
        write_png(&p, &img).unwrap();
        let file = std::fs::read(os::to_path(&p)).unwrap();
        assert!(file.len() < img.px.len(), "compressed");
        let mut r = png::Decoder::new(io::Cursor::new(&file)).read_info().unwrap();
        let mut px = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut px).unwrap();
        assert_eq!((info.width, info.height, info.color_type), (300, 120, png::ColorType::Rgb));
        assert_eq!(px, img.px);

        let e = write_png(&p, &img).unwrap_err();
        assert!(e.exists && std::fs::read(os::to_path(&p)).unwrap() == file, "not replaced: {}", e.message);
        assert!(!write_png(&os::join(&dir, "no/t.png"), &img).unwrap_err().exists);
        assert!(write_png(&os::join(&dir, "e.png"), &RgbImage::default()).is_err());
    }
}
