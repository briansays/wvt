//! Live rows on the GPU against those on the CPU. Without a usable GPU nothing is checked;
//! WVT_REQUIRE_GPU=1 makes that an error, for a computer that has one.
mod util;
use util::*;
use wvt_live::device::StreamConfig;
use wvt_live::live::{LiveEngine, LiveParams};

/// The mean level of each column (dB) over some rows.
fn levels(e: &LiveEngine, gpu: bool) -> Vec<f32> {
    assert!(wait_for(5.0, || e.stats().unwrap().gpu == gpu), "the rows go to the other side");
    e.take_rows();
    let (mut sum, mut rows) = (Vec::new(), 0);
    assert!(wait_for(5.0, || {
        let r = e.take_rows();
        sum.resize(r.cols.max(sum.len()), 0f32);
        for row in r.lin.chunks_exact(r.cols.max(1)) {
            sum.iter_mut().zip(row).for_each(|(s, v)| *s += v);
            rows += 1;
        }
        rows >= 10
    }));
    assert!(e.take_density().is_some(), "the density comes from the CPU all the same");
    sum.iter().map(|s| 10.0 * (s / rows as f32).log10()).collect()
}

#[test]
fn rows() {
    wvt_gpu::init(wvt_gpu::Mode::Auto, None).unwrap();
    if !wvt_gpu::enabled() {
        assert!(std::env::var_os("WVT_REQUIRE_GPU").is_none(), "no GPU: {}", wvt_gpu::info().reason);
        return;
    }
    let mut e = LiveEngine::default();
    e.set_params(LiveParams { nfft: 1024, rows_per_sec: 20.0, density: true, ..Default::default() });
    e.start(&StreamConfig { rate: 10e6, ..Default::default() }).unwrap();
    let gpu = levels(&e, true);
    wvt_gpu::set_enabled(false);
    let cpu = levels(&e, false);
    wvt_gpu::set_enabled(true);
    levels(&e, true);
    // The strongest signal is at the same place. The simulator makes other samples for each row.
    let peak = |l: &[f32]| l.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    let (g, c) = (peak(&gpu), peak(&cpu));
    assert!(gpu.len() == 1024 && g.0.abs_diff(c.0) <= 1 && (g.1 - c.1).abs() < 1.0, "{g:?}, {c:?}");
    e.stop();
}
