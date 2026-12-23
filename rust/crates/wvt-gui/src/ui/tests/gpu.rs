//! The switch for the GPU, and what the status bar says about it.
use super::*;

#[test]
fn switch_and_status() {
    wvt_gpu::init(wvt_gpu::Mode::Auto, None).unwrap();
    let info = wvt_gpu::info();
    let mut b = Bench::new();
    b.menu("Tools");
    assert_eq!(b.shows("Use the GPU"), info.available);
    if !info.available {
        assert!(std::env::var_os("WVT_REQUIRE_GPU").is_none(), "no GPU: {}", info.reason);
        assert_eq!(b.shows("CPU"), info.built, "a build without the GPU does not speak of it");
        return;
    }
    // The recording is small.
    wvt_gpu::set_limits_for_test(Some(wvt_gpu::Limits { spec_min_input: 0.0, ..wvt_gpu::limits() }));
    let tag = format!("GPU {}", info.model);
    // The switch computes the view again on the other side.
    for on in [false, true] {
        if !b.shows("Use the GPU") {
            b.menu("Tools");
        }
        b.click("Use the GPU");
        assert_eq!(wvt_gpu::enabled(), on);
        b.frame(vec![]);
        b.wait("the waterfall", |b| b.app.viewer.waterfall.as_ref().is_some_and(|w| w.gpu == on));
        b.frame(vec![]);
        assert_eq!((b.shows(&tag), b.shows("CPU |")), (on, !on));
    }
    let at = b.text(&format!("{tag} |"));
    b.point(at);
    b.time += 2.0;
    b.frame(vec![]);
    b.frame(vec![]);
    assert!(b.shows(&info.version), "the details are in the tooltip");
    wvt_gpu::set_limits_for_test(None);
}
