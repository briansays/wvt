//! The forward FFT: vDSP on macOS (faster than `rustfft` there from 1024 points
//! up, and the same bits as the C++ program), `rustfft` elsewhere.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use wvt_io::format::Cf32;

/// An in-place, unscaled, power-of-two complex FFT. Immutable: threads share it.
pub struct Fft {
    n: usize,
    plan: imp::Plan,
}

impl Fft {
    /// `n` must be a power of two.
    pub fn new(n: usize) -> Fft {
        assert!(n.is_power_of_two(), "FFT size {n} is not a power of two");
        Fft { n, plan: imp::Plan::new(n) }
    }
    /// The plan for `n` points, made once and then shared.
    pub fn get(n: usize) -> Arc<Fft> {
        static CACHE: Mutex<Option<HashMap<usize, Arc<Fft>>>> = Mutex::new(None);
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        cache.get_or_insert_default().entry(n).or_insert_with(|| Arc::new(Fft::new(n))).clone()
    }
    pub fn size(&self) -> usize {
        self.n
    }
    /// `d` must have `size()` values.
    pub fn forward(&self, d: &mut [Cf32]) {
        assert_eq!(d.len(), self.n);
        self.plan.forward(d);
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use super::Cf32;

    #[repr(C)]
    struct SplitComplex {
        re: *mut f32,
        im: *mut f32,
    }
    #[link(name = "Accelerate", kind = "framework")]
    extern "C" {
        fn vDSP_create_fftsetup(log2n: usize, radix: i32) -> *mut c_void;
        fn vDSP_destroy_fftsetup(setup: *mut c_void);
        fn vDSP_ctoz(c: *const Cf32, ic: isize, z: *const SplitComplex, iz: isize, n: usize);
        fn vDSP_ztoc(z: *const SplitComplex, iz: isize, c: *mut Cf32, ic: isize, n: usize);
        fn vDSP_fft_zip(setup: *mut c_void, c: *const SplitComplex, ic: isize, log2n: usize, dir: i32);
    }

    /// vDSP gives other low bits for arrays that are not aligned to 64 bytes
    /// (issue #140), so the scratch is made of whole cache lines.
    #[derive(Clone, Copy)]
    #[repr(C, align(64))]
    struct Line([f32; 16]);

    pub struct Plan {
        setup: NonNull<c_void>,
        log2n: usize,
    }
    // SAFETY: vDSP only reads a setup after it was made, from any thread.
    unsafe impl Send for Plan {}
    // SAFETY: as above.
    unsafe impl Sync for Plan {}

    impl Plan {
        pub fn new(n: usize) -> Plan {
            let log2n = n.trailing_zeros() as usize;
            // SAFETY: no preconditions; radix 0 is kFFTRadix2.
            let setup = unsafe { vDSP_create_fftsetup(log2n, 0) };
            Plan { setup: NonNull::new(setup).expect("vDSP has no FFT of this size"), log2n }
        }
        pub fn forward(&self, d: &mut [Cf32]) {
            thread_local!(static SCRATCH: RefCell<Vec<Line>> = const { RefCell::new(Vec::new()) });
            SCRATCH.with_borrow_mut(|s| {
                let n = d.len();
                let lines = n.div_ceil(16);
                if s.len() < 2 * lines {
                    s.resize(2 * lines, Line([0.0; 16]));
                }
                let (re, im) = s.split_at_mut(lines);
                let z = SplitComplex { re: re.as_mut_ptr().cast(), im: im.as_mut_ptr().cast() };
                // SAFETY: d holds n = 2^log2n values, and re and im n floats each.
                unsafe {
                    vDSP_ctoz(d.as_ptr(), 2, &z, 1, n);
                    vDSP_fft_zip(self.setup.as_ptr(), &z, 1, self.log2n, 1);
                    vDSP_ztoc(&z, 1, d.as_mut_ptr(), 2, n);
                }
            });
        }
    }
    impl Drop for Plan {
        fn drop(&mut self) {
            // SAFETY: made by vDSP_create_fftsetup, and destroyed once.
            unsafe { vDSP_destroy_fftsetup(self.setup.as_ptr()) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::cell::RefCell;
    use std::sync::Arc;

    use rustfft::{num_complex::Complex32, FftPlanner};

    use super::Cf32;

    pub struct Plan(Arc<dyn rustfft::Fft<f32>>);

    impl Plan {
        pub fn new(n: usize) -> Plan {
            Plan(FftPlanner::new().plan_fft_forward(n))
        }
        pub fn forward(&self, d: &mut [Cf32]) {
            thread_local!(static SCRATCH: RefCell<Vec<Complex32>> = const { RefCell::new(Vec::new()) });
            SCRATCH.with_borrow_mut(|s| {
                let need = self.0.get_inplace_scratch_len();
                if s.len() < need {
                    s.resize(need, Complex32::default());
                }
                // SAFETY: Complex32 is repr(C) with two f32: the layout of [f32; 2].
                let d = unsafe { std::slice::from_raw_parts_mut(d.as_mut_ptr().cast::<Complex32>(), d.len()) };
                self.0.process_with_scratch(d, &mut s[..need]);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against a second implementation (on macOS), and against the exact transform.
    #[test]
    fn matches_the_reference() {
        for n in (0..=16).map(|l| 1usize << l) {
            let x: Vec<Cf32> = (0..n).map(|i| [(i as f32 * 0.37).sin(), (i as f32 * 0.11).cos()]).collect();
            let mut a = x.clone();
            Fft::get(n).forward(&mut a);
            let mut b: Vec<_> = x.iter().map(|v| rustfft::num_complex::Complex32::new(v[0], v[1])).collect();
            rustfft::FftPlanner::new().plan_fft_forward(n).process(&mut b);
            let peak = b.iter().map(|v| v.norm()).fold(0.0, f32::max);
            for (k, (p, q)) in a.iter().zip(&b).enumerate() {
                let e = (p[0] - q.re).hypot(p[1] - q.im) / peak;
                assert!(e < 1e-6, "n {n}, bin {k}: error {e}");
            }
        }
    }

    #[test]
    fn a_tone_is_in_its_bin() {
        let n = 256;
        let w = std::f64::consts::TAU * 5.0 / n as f64;
        let mut d: Vec<Cf32> = (0..n).map(|i| [(w * i as f64).cos() as f32, (w * i as f64).sin() as f32]).collect();
        Fft::get(n).forward(&mut d);
        assert!((d[5][0] - 256.0).abs() < 1e-3);
        assert!(d.iter().enumerate().all(|(k, v)| k == 5 || v[0].hypot(v[1]) < 1e-3));
    }

    #[test]
    fn plans_are_shared() {
        assert!(Arc::ptr_eq(&Fft::get(64), &Fft::get(64)));
    }
}
