//! The colormaps of ImPlot, with its names: the configuration and the session files have them.
use egui::Color32;

pub struct Colormap {
    pub name: &'static str,
    /// Colors with nothing between them.
    steps: bool,
    keys: &'static [u32],
}

#[rustfmt::skip]
pub const ALL: [Colormap; 16] = [
    Colormap { name: "Deep", steps: true, keys: &[0x4c72b0, 0xdd8452, 0x55a868, 0xc44e52, 0x8172b3, 0x937860, 0xda8bc3, 0x8c8c8c, 0xccb974, 0x64b5cd] },
    Colormap { name: "Dark", steps: true, keys: &[0xe41a1c, 0x377eb8, 0x4daf4a, 0x984ea3, 0xff7f00, 0xffff33, 0xa65628, 0xf781bf, 0x999999] },
    Colormap { name: "Pastel", steps: true, keys: &[0xfbb4ae, 0xb3cde3, 0xccebc5, 0xdecbe4, 0xfed9a6, 0xffffcc, 0xe5d8bd, 0xfddaec, 0xf2f2f2] },
    Colormap { name: "Paired", steps: true, keys: &[0x42cee3, 0x1f78b4, 0xb2df8a, 0x33a02c, 0xfb9a99, 0xe31a1c, 0xfdbf6f, 0xff7f00, 0xcab2d6, 0x6a3d9a, 0xffff99, 0xb15928] },
    Colormap { name: "Viridis", steps: false, keys: &[0x440154, 0x482475, 0x414487, 0x355f8d, 0x2a788e, 0x21918c, 0x22a884, 0x44bf70, 0x7ad151, 0xbddf26, 0xfde725] },
    Colormap { name: "Plasma", steps: false, keys: &[0x0d0887, 0x41049d, 0x6a00a8, 0x8f0da4, 0xb12a90, 0xcc4778, 0xe16462, 0xf2844b, 0xfca636, 0xfcce25, 0xf0f921] },
    Colormap { name: "Hot", steps: false, keys: &[0x400000, 0x800000, 0xbf0000, 0xff0000, 0xff4000, 0xff8000, 0xffbf00, 0xffff00, 0xffff55, 0xffffaa, 0xffffff] },
    Colormap { name: "Cool", steps: false, keys: &[0x00ffff, 0x1ae6ff, 0x33ccff, 0x4db3ff, 0x6699ff, 0x8080ff, 0x9966ff, 0xb34dff, 0xcc33ff, 0xe61aff, 0xff00ff] },
    Colormap { name: "Pink", steps: false, keys: &[0x4a0000, 0x7b4242, 0x9e5d5d, 0xba7272, 0xc69784, 0xd0b493, 0xdacea1, 0xe4e4ae, 0xededcd, 0xf6f6e7, 0xffffff] },
    Colormap { name: "Jet", steps: false, keys: &[0x0000aa, 0x0000ff, 0x0055ff, 0x00aaff, 0x00ffff, 0x55ffaa, 0xaaff55, 0xffff00, 0xffaa00, 0xff5500, 0xff0000] },
    Colormap { name: "Twilight", steps: false, keys: &[0xe2d9e2, 0xa6bfca, 0x6d90c0, 0x5f58b0, 0x531e7c, 0x2f1436, 0x64194b, 0x9f3c50, 0xc0755e, 0xd0b39e, 0xe2d9e2] },
    Colormap { name: "RdBu", steps: false, keys: &[0x67001f, 0xb2182b, 0xd6604d, 0xf4a582, 0xfddbc7, 0xf7f7f7, 0xd1e5f0, 0x92c5de, 0x4393c3, 0x2166ac, 0x053061] },
    Colormap { name: "BrBG", steps: false, keys: &[0x543005, 0x8c510a, 0xbf812d, 0xdfc27d, 0xf6e8c3, 0xf5f5f5, 0xc7eae5, 0x80cdc1, 0x35978f, 0x01665e, 0x003c30] },
    Colormap { name: "PiYG", steps: false, keys: &[0x8e0152, 0xc51b7d, 0xde77ae, 0xf1b6da, 0xfde0ef, 0xf7f7f7, 0xe6f5d0, 0xb8e186, 0x7fbc41, 0x4d9221, 0x276419] },
    Colormap { name: "Spectral", steps: false, keys: &[0x9e0142, 0xd53e4f, 0xf46d43, 0xfdae61, 0xfee08b, 0xffffbf, 0xe6f598, 0xabdda4, 0x66c2a5, 0x3288bd, 0x5e4fa2] },
    Colormap { name: "Greys", steps: false, keys: &[0xffffff, 0x000000] },
];
pub const VIRIDIS: usize = 4;

/// The index of a name; the case matters only when `exact`.
pub fn find(name: &[u8], exact: bool) -> Option<usize> {
    ALL.iter()
        .position(|m| if exact { m.name.as_bytes() == name } else { m.name.as_bytes().eq_ignore_ascii_case(name) })
}

impl Colormap {
    /// The color at `t`, 0 to 1.
    pub fn at(&self, t: f32) -> Color32 {
        let part = |c: u32, shift: u32| c >> shift & 255;
        let (a, b, s) = if self.steps {
            let k = self.keys[((self.keys.len() as f32 * t) as usize).min(self.keys.len() - 1)];
            (k, k, 0)
        } else {
            // 255 steps from a key to the next.
            let i = ((255 * (self.keys.len() - 1)) as f32 * t + 0.5) as usize;
            let k = (i / 255).min(self.keys.len() - 1);
            (self.keys[k], self.keys[(k + 1).min(self.keys.len() - 1)], (i % 255) as u32)
        };
        let mix = |shift| ((part(a, shift) * (256 - s) + part(b, shift) * s) >> 8) as u8;
        Color32::from_rgb(mix(16), mix(8), mix(0))
    }
    pub fn table(&self) -> [Color32; 256] {
        std::array::from_fn(|i| self.at(i as f32 / 255.0))
    }
}

#[cfg(test)]
#[test]
fn colors() {
    let v = &ALL[VIRIDIS];
    assert_eq!(
        (v.name, v.at(0.0), v.at(1.0)),
        ("Viridis", Color32::from_rgb(68, 1, 84), Color32::from_rgb(253, 231, 37))
    );
    assert_eq!((find(b"viridis", false), find(b"viridis", true), find(b"Greys", true)), (Some(4), None, Some(15)));
    let greys = ALL[15].table();
    assert!(greys.windows(2).all(|w| w[0].r() >= w[1].r()) && greys[128].r().abs_diff(127) < 2);
}
