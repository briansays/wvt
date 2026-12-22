//! Mono 16-bit PCM WAV files. The header sizes are rewritten about once a
//! second, so a file cut short (crash, power loss) still opens.
use bstr::{BStr, BString};
use std::fs::File;
use std::io::Write;
use wvt_common::{num, os, time};

pub struct WavWriter {
    f: File,
    path: BString,
    rate: u32,
    samples: u64,
    since_header: u64,
}

fn header(rate: u32, data_bytes: u32) -> [u8; 44] {
    let mut h = [0; 44];
    let mut put = |at: usize, v: &[u8]| h[at..at + v.len()].copy_from_slice(v);
    put(0, b"RIFF");
    put(4, &(36 + data_bytes).to_le_bytes());
    put(8, b"WAVEfmt ");
    put(16, &16u32.to_le_bytes());
    put(20, &1u16.to_le_bytes()); // PCM
    put(22, &1u16.to_le_bytes()); // mono
    put(24, &rate.to_le_bytes());
    put(28, &(rate * 2).to_le_bytes());
    put(32, &2u16.to_le_bytes());
    put(34, &16u16.to_le_bytes());
    put(36, b"data");
    put(40, &data_bytes.to_le_bytes());
    h
}

impl WavWriter {
    /// Creates `path` and missing folders. Fails if the file exists.
    pub fn create(path: &[u8], rate: u32) -> Result<WavWriter, String> {
        os::make_dirs(os::dir_part(path))?;
        let name = BStr::new(path);
        let mut f = os::create_new(path).map_err(|e| format!("cannot create '{name}': {}", os::error_text(&e)))?;
        f.write_all(&header(rate, 0)).map_err(|e| format!("cannot write '{name}': {}", os::error_text(&e)))?;
        Ok(WavWriter { f, path: path.into(), rate, samples: 0, since_header: 0 })
    }

    /// Samples are clipped to [-1, 1]; one that is not finite is 0.
    pub fn write(&mut self, s: &[f32]) -> Result<(), String> {
        // 16-bit data is limited to 2 GB per RIFF size field; stop well before.
        if (self.samples + s.len() as u64) * 2 > 0x7fff_0000 {
            return Err("WAV file size limit reached".into());
        }
        let part = |&x: &f32| {
            let x = if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 };
            ((x * 32767.0).round_ties_even() as i16).to_le_bytes()
        };
        let bytes: Vec<u8> = s.iter().flat_map(part).collect();
        self.f.write_all(&bytes).map_err(|e| format!("cannot write '{}': {}", self.path, os::error_text(&e)))?;
        self.samples += s.len() as u64;
        self.since_header += s.len() as u64;
        if self.since_header >= u64::from(self.rate) {
            self.patch_header();
        }
        Ok(())
    }

    fn patch_header(&mut self) {
        self.since_header = 0;
        // If this fails, the next write fails too, and that one is reported.
        let _ = os::write_at(&self.f, 0, &header(self.rate, self.samples as u32 * 2));
    }

    pub fn path(&self) -> &BStr {
        self.path.as_ref()
    }
    pub fn samples(&self) -> u64 {
        self.samples
    }
    pub fn seconds(&self) -> f64 {
        if self.rate > 0 {
            self.samples as f64 / f64::from(self.rate)
        } else {
            0.0
        }
    }
}

/// Dropping the writer finishes the file.
impl Drop for WavWriter {
    fn drop(&mut self) {
        self.patch_header();
    }
}

/// `<prefix>_YYYYMMDD_HHMMSS_<freq>MHz_<mode>.wav`, with `~` expanded.
pub fn wav_path(prefix: &[u8], freq_hz: f64, mode: &str) -> BString {
    let mut p = os::expand_home(if prefix.is_empty() { b"wvt-audio" } else { prefix });
    let stamp = time::utc(time::now() as i64).stamp();
    p.extend_from_slice(format!("_{stamp}_{}MHz_{mode}.wav", num::trimmed(freq_hz / 1e6, 0)).as_bytes());
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    // The WAV case of audio_check.
    #[test]
    fn round_trip() {
        let t = tempfile::tempdir().unwrap();
        let path = os::join(os::from_path(t.path()), "new/a.wav");
        let s: Vec<f32> = (0..48000).map(|i| 0.5 * (i as f32 * 0.0576).sin()).collect();
        let mut w = WavWriter::create(&path, 48000).unwrap();
        w.write(&s).unwrap();
        w.write(&[2.0, -2.0, f32::NAN]).unwrap();
        assert_eq!((w.samples(), w.seconds().floor()), (48003, 1.0));
        let b = std::fs::read(os::to_path(&path)).unwrap();
        assert_eq!(b[40..44], 96000u32.to_le_bytes(), "the sizes are right while the file is still open");
        drop(w);
        let b = std::fs::read(os::to_path(&path)).unwrap();
        assert_eq!(b.len(), 44 + 96006);
        assert_eq!(b[..44], header(48000, 96006));
        assert_eq!(b[44 + 96000..], [0xff, 0x7f, 0x01, 0x80, 0, 0]);
        assert!(WavWriter::create(&path, 48000).is_err(), "never replaces a file");
        assert!(wav_path(b"x", 100.1e6, "fm").ends_with(b"_100.1MHz_fm.wav"));
    }
}
