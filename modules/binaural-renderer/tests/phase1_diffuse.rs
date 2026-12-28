//! Spatial G5 checks use unsmoothed 25 Hz samples, including both endpoints.
//! The companion example replays at 5 Hz spacing and 3,200 off-grid points.
#[path = "../examples/measure_diffuse.rs"]
mod diffuse;

use diffuse::Subject;

#[test]
fn g5_analytic_control_both_decoders_and_orders() {
    diffuse::check(&[Subject::Analytic], false);
}

#[test]
fn g5_measured_grid_and_independent_sphere_both_decoders_and_orders() {
    let mut heads = vec![Subject::H7];
    // A local HUTUBS asset is deliberately outside the distribution. Only
    // count that replay as evidence if the path was supplied and recorded.
    let hutubs = std::env::var_os("MERULA_G5_HUTUBS_SOFA");
    if let Some(path) = &hutubs {
        heads.push(Subject::Hutubs(path.to_str().unwrap()));
    }
    diffuse::check(&heads, false);
}
