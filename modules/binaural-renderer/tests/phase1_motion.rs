//! Offline release checks against public scene input and final ear samples.
//! The example shares the same analysis with a larger optional measurement grid.
#[path = "../examples/measure_motion.rs"]
mod measure;

#[test]
fn g3_signed_itd_in_tones_and_octave_pink_noise() {
    let h7 = measure::g3(&measure::dry(false), false);
    let control = measure::g3(&measure::dry(true), false);
    assert!(h7 && control);
}

#[test]
fn g4_common_origin_and_complete_bidirectional_filter_tails() {
    let h7 = measure::alignment(&measure::dry(false), false);
    let control = measure::alignment(&measure::dry(true), false);
    assert!(h7 && control);
}

#[test]
fn g4_magls_pc_directional_knots_and_held_out_tails() {
    let mut cfg = measure::dry(false);
    cfg.hybrid.decoder = nsp_binaural::DecoderMode::MagLsPc;
    assert!(measure::alignment(&cfg, false));
}

#[test]
fn g4_transport_origin_and_frequency_dependent_acoustic_delays() {
    let h7 = measure::transport(&measure::dry(false), false);
    let control = measure::transport(&measure::dry(true), false);
    assert!(h7 && control);
}

#[test]
fn g4_odd_and_extreme_block_lengths_preserve_arrivals_and_waveforms() {
    assert!(measure::splits(&measure::dry(false)));
}

#[test]
fn g4_real_head_motion_handoff_notches_and_distortion() {
    assert!(measure::motion(&measure::dry(false), false));
}

#[test]
fn g4_folded_screen_matches_direct_modulated_taps() {
    measure::check_fade_screen();
}

#[test]
fn g4_measured_weak_ears_and_between_bin_handoffs() {
    use nsp_binaural::DecoderMode;
    for mode in [DecoderMode::BiMagLs, DecoderMode::MagLsPc] {
        let mut cfg = measure::dry(false);
        cfg.hybrid.decoder = mode;
        for order in [3, 4] {
            cfg.hybrid.hoa_order = order;
            measure::replay_regressions(&cfg);
            let max = measure::sparse_linearity(&cfg);
            eprintln!("{mode:?} {order}OA, sparse superposition residual {max:e}");
            assert!(max < 10_f64.powf(-110. / 20.));
        }
    }
}
