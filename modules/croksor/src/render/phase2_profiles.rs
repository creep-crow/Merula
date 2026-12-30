//! End-to-end control and render checks for the v3/v4 headphone extensions.
use super::tests::{Handle, native, native_v2};
use super::*;
use std::{
    ffi::CString,
    fs,
    io::Write,
    ptr::{null, null_mut},
};

fn v3(flags: u32) -> NativeBinauralConfigV3 {
    let mut base = native_v2(1, 1);
    base.base.version = 3;
    base.base.size = size_of::<NativeBinauralConfigV3>() as u32;
    NativeBinauralConfigV3 {
        base,
        flags,
        prediction_us: 0,
    }
}

impl NativeBinauralConfigV3 {
    fn ptr(&self) -> *const NativeBinauralConfig {
        std::ptr::from_ref(self).cast()
    }
}

// Two native beds: FL and the independent low-frequency feed. Use a
// nonzero value in every frame to catch skipped, repeated or mis-sliced PCM.
fn beds() -> Vec<u8> {
    let mut data = Vec::new();
    for (slot, kind) in [2_u32, 16].into_iter().enumerate() {
        for field in [slot as u32 + 1, 480, kind, 4] {
            data.extend(field.to_le_bytes());
        }
        for field in [0_f32, 0., -1., 1.] {
            data.extend(field.to_le_bytes());
        }
    }
    for i in 0..480 {
        data.extend(sample(i).to_le_bytes());
    }
    for _ in 0..480 {
        data.extend(0.125_f32.to_le_bytes());
    }
    data
}

fn sample(i: usize) -> f32 {
    (i % 480 + 1) as f32 / 2048.
}

pub(super) fn output(stage: &mut Stage, seq: u64) -> Vec<f32> {
    let mut samples = vec![f32::NAN; 960];
    let mut tap = telemetry::Control::objects(false).producer();
    let input = beds();
    crate::unified_input::allocations::start();
    stage
        .process(
            seq,
            &[(0, 2, &input, 0)],
            &mut tap,
            false,
            None,
            &mut samples,
        )
        .unwrap();
    crate::unified_input::allocations::assert_none();
    samples
}

fn file<T>(ext: &str, data: &[u8], run: impl FnOnce(*const c_char) -> T) -> T {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("hp-{}-{id}.{ext}", std::process::id()));
    let name = CString::new(path.to_str().unwrap()).unwrap();
    fs::File::create_new(&path)
        .unwrap()
        .write_all(data)
        .unwrap();
    let result = run(name.as_ptr());
    fs::remove_file(path).unwrap();
    result
}

fn matrix(gain: f32, delay: usize) -> Vec<u8> {
    let bytes = (delay as u32 + 1) * 16;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(3u16.to_le_bytes());
    wav.extend(4u16.to_le_bytes());
    wav.extend(48_000u32.to_le_bytes());
    wav.extend(768_000u32.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(32u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    wav.resize(wav.len() + delay * 16, 0);
    for value in [gain, -gain, 0., 0.] {
        wav.extend(value.to_le_bytes());
    }
    wav
}

pub(super) fn stage(tracking: bool) -> Stage {
    stage_with_matrix(tracking, 0.5, 0)
}
fn stage_with_matrix(tracking: bool, gain: f32, delay: usize) -> Stage {
    file("wav", &matrix(gain, delay), |path| {
        let mut cfg = v3(TRACKING);
        cfg.base.base.brir = path;
        cfg.base.base.mode = 2;
        if !tracking {
            cfg.base.base.size = 88;
            cfg.base.base.version = 1;
        }
        unsafe { Stage::new(cfg.ptr(), false) }.unwrap()
    })
}

pub(super) fn replace(stage: &Stage, gain: f32, delay: usize) -> PreparedHeadphones {
    file("wav", &matrix(gain, delay), |path| {
        let mut cfg = v3(REPLACE_PROFILES);
        cfg.base.base.brir = path;
        cfg.base.base.mode = 2;
        unsafe { stage.live.prepare_reload(cfg.ptr()) }.unwrap()
    })
}

// Only the opted-in test pipeline pauses between slices. The producer uses
// the public FFI on its own thread. Deadlines bound broken tests, not cadence.
pub(super) type PoseTrace = mpsc::Sender<(usize, usize, u64, mpsc::Sender<()>)>;
const TRACE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub(super) fn observe_slice(
    live: &BinauralLiveControl,
    start: usize,
    frames: usize,
    engine: &b::BinauralEngine,
) {
    if let Some(trace) = live.pose_trace.get() {
        let (resume, wait) = mpsc::channel();
        if trace
            .send((start, frames, engine.pose_timestamp_ns(), resume))
            .is_ok()
        {
            let _ = wait.recv_timeout(TRACE_TIMEOUT);
        }
    }
}

#[test]
fn phase2_pose_ffi_consumes_four_400_hz_samples_in_one_packet() {
    const STEP_NS: u64 = 2_500_000;
    let cfg = v3(TRACKING);
    let pipe = Handle(unsafe {
        nsp_pipeline_create_binaural_live(4, c"".as_ptr(), 0, cfg.ptr(), 0, 0, null())
    });
    assert!(!pipe.0.is_null());
    let (trace, rx) = mpsc::channel();
    unsafe { control(pipe.0) }
        .unwrap()
        .pose_trace
        .set(trace)
        .unwrap();
    let data = beds();
    // Keep every synthetic measurement in the QPC past. Neither the ABI's
    // future-sample guard nor the renderer's real QPC read is replaced.
    let first = qpc_ns() - 3 * STEP_NS;
    let publish = |slice: usize| {
        let timestamp_ns = first + slice as u64 * STEP_NS;
        let (s, c) = (slice as f32 * 0.001).sin_cos();
        let pose = b::HeadPose {
            quat_xyzw: [0., 0., s, c],
            timestamp_ns,
            flags: 1,
            ..Default::default()
        };
        let rc = unsafe { nsp_pipeline_set_head_pose(pipe.0, &pose) };
        assert_eq!(rc, 0);
        // A late packet between two slices must not displace the valid one.
        if slice == 2 {
            let late = b::HeadPose {
                timestamp_ns: first,
                ..pose
            };
            assert_eq!(unsafe { nsp_pipeline_set_head_pose(pipe.0, &late) }, -1);
        }
        (timestamp_ns, rc)
    };
    let mut sample = publish(0);
    assert_eq!(
        unsafe { nsp_pipeline_submit(pipe.0, 0, 2, data.as_ptr(), data.len()) },
        0
    );
    for slice in 0..4 {
        let (start, frames, consumed, resume) = rx.recv_timeout(TRACE_TIMEOUT).unwrap();
        let (input, rc) = sample;
        println!(
            "P2_POSE slice={slice} start={start} frames={frames} input_ns={input} ffi_rc={rc} consumed_ns={consumed}"
        );
        assert_eq!((start, frames, consumed), (slice * 120, 120, input));
        if slice < 3 {
            sample = publish(slice + 1);
        }
        resume.send(()).unwrap();
    }
    let report = pipe.finish();
    assert!(report.contains(r#""passed":true"#), "{report}");
    assert!(rx.try_recv().is_err());
    let metrics = unsafe { control(pipe.0) }.unwrap().metrics.read().unwrap();
    assert_eq!(metrics[4], first + 3 * STEP_NS);
}

#[test]
fn tracking_abi_preserves_480_frame_transport_and_subblock_tails() {
    assert_eq!(size_of::<NativeBinauralConfigV3>(), 104);
    assert_eq!(std::mem::offset_of!(NativeBinauralConfigV3, flags), 96);
    assert_eq!(
        std::mem::offset_of!(NativeBinauralConfigV3, prediction_us),
        100
    );
    assert_eq!(nsp_pipeline_binaural_capabilities() & 63, 63);
    for (flags, us) in [(0, 0), (3, 0), (4, 0), (1, 15_001), (2, 1), (2, 0)] {
        let mut bad = v3(flags);
        bad.prediction_us = us;
        assert!(unsafe { Stage::new(bad.ptr(), false) }.is_err());
    }
    let mut plain = stage(false);
    let mut timed = stage(true);
    for seq in 0..5 {
        assert_eq!(output(&mut plain, seq), output(&mut timed, seq));
    }
    let a = plain.finish().unwrap();
    assert_eq!(a, timed.finish().unwrap());
    assert_eq!(a.len(), 96);
}

#[test]
fn changing_an_inactive_profile_keeps_the_audible_history_and_level() {
    for tracking in [false, true] {
        for mode in [0, 1, 2] {
            let mut s = stage(tracking);
            let mut reference = stage(tracking);
            let mut scalar = native();
            scalar.mode = mode;
            scalar.externalization = 0.75;
            for engine in [&s, &reference] {
                let words = unsafe { engine.live.prepare_settings(&scalar) }.unwrap();
                engine.live.publish_settings(words);
            }
            for seq in 0..10 {
                assert_eq!(output(&mut s, seq), output(&mut reference, seq));
            }
            let fixture = include_bytes!("../../../binaural-renderer/tests/data/phase0.sofa");
            let room = matrix(if mode == 2 { 0.5 } else { 0.25 }, 0);
            let request = file("wav", &room, |path| {
                file("sofa", fixture, |head| {
                    let mut cfg = v3(REPLACE_PROFILES);
                    cfg.base.base.mode = mode;
                    cfg.base.base.externalization = 0.75;
                    cfg.base.base.brir = path;
                    if mode != 1 {
                        cfg.base.base.sofa = head;
                        // A changed but dormant hybrid control must not start a
                        // resource crossfade on the matrix or crossfeed paths.
                        cfg.base.base.radius_mm = 99.;
                        cfg.base.base.max_direct = 32;
                    } else {
                        cfg.base.base.cutoff = 590.;
                    }
                    unsafe { s.live.prepare_reload(cfg.ptr()) }.unwrap()
                })
            });
            s.live.publish_reload(request);
            for seq in 10..15 {
                let actual = output(&mut s, seq);
                let expected = output(&mut reference, seq);
                let residual = actual
                    .iter()
                    .zip(expected)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0., f32::max);
                assert_eq!(residual, 0., "mode {mode}, tracked {tracking}, seq {seq}");
                assert!(!s.transition.fading());
            }
            assert_ne!(s.last[BANK_ID], 0);
            if mode == 1 {
                assert_eq!(config(s.last).crossfeed.lowpass_hz, 590.);
            } else {
                assert_eq!(config(s.last).hybrid.max_direct_objects, 32);
            }
            // An ordinary scalar mode change must reach the newly prepared
            // matrix, not the retired one.
            if mode != 2 {
                scalar.mode = 2;
                let update = unsafe { s.live.prepare_reload(&scalar) }.unwrap();
                s.live.publish_reload(update);
                for seq in 15..18 {
                    output(&mut s, seq);
                }
                let samples = output(&mut s, 18);
                assert_eq!(samples[2 * 48], 0.125 + 0.25 * sample(0));
            }
        }
    }
}

#[test]
fn discontinuity_disposes_the_old_engine_before_new_samples() {
    for tracking in [false, true] {
        let mut s = stage(tracking);
        let mut fresh = stage_with_matrix(tracking, 0.25, 2400);
        output(&mut s, 0);
        let replacement = replace(&s, 0.25, 2400);
        s.live.publish_reload(replacement);
        for seq in 1..=4 {
            output(&mut s, seq);
            assert!(s.transition.fading());
        }
        // Drop packet 5. Its replacement must sound exactly like a new
        // session plus SceneIngest's 64-frame recovery ramp on both ears.
        for seq in 6..14 {
            let mut expected = output(&mut fresh, seq - 6);
            if seq == 6 {
                for (i, sample) in expected[..128].iter_mut().enumerate() {
                    *sample *= (i / 2) as f32 / 64.;
                }
            }
            assert_eq!(output(&mut s, seq), expected);
            assert!(!s.transition.fading());
        }
    }
}

fn scalar_mode(s: &Stage, mode: u32) {
    let mut cfg = native();
    cfg.mode = mode;
    let request = unsafe { s.live.prepare_reload(&cfg) }.unwrap();
    s.live.publish_reload(request);
}

fn crossfeed_with_dormant_room(tracking: bool) -> Stage {
    let mut s = stage_with_matrix(tracking, 0.75, 2400);
    scalar_mode(&s, 0);
    for seq in 0..4 {
        output(&mut s, seq);
    }
    s
}

#[test]
fn a_file_replacement_retires_an_unheard_mode_but_keeps_an_audible_fade() {
    for tracking in [false, true] {
        // A has 5 packets of predelay. At 5 the first arrival is imminent,
        // but no sample of A has been mixed. At 6 its fade is audible.
        for age in [1, 5, 6] {
            let mut changing = crossfeed_with_dormant_room(tracking);
            let mut reference = crossfeed_with_dormant_room(tracking);
            scalar_mode(&changing, 2);
            if age == 6 {
                scalar_mode(&reference, 2);
            }
            let at = 4 + age;
            for seq in 4..at {
                assert_eq!(output(&mut changing, seq), output(&mut reference, seq));
            }
            // If A was still inaudible, hear exactly a direct change to B.
            // Otherwise A must continue playing while B warms up.
            changing.live.publish_reload(replace(&changing, 0.25, 4800));
            if age != 6 {
                reference
                    .live
                    .publish_reload(replace(&reference, 0.25, 4800));
            }
            for seq in at..at + 13 {
                let actual = output(&mut changing, seq);
                if age != 6 || seq < at + 10 {
                    let expected = output(&mut reference, seq);
                    assert_eq!(
                        actual, expected,
                        "tracking={tracking}, age={age}, seq={seq}"
                    );
                }
            }
            assert!(!changing.transition.fading());
            assert_eq!(changing.last[0], 2);
        }
    }
}

#[test]
fn identical_room_files_during_a_mode_edit_follow_the_scalar_reference() {
    for tracking in [false, true] {
        for (age, lfe_db) in [(1, 0.), (5, -3.), (6, -6.)] {
            let mut changing = crossfeed_with_dormant_room(tracking);
            let mut reference = crossfeed_with_dormant_room(tracking);
            let at = 4 + age;
            for s in [&mut changing, &mut reference] {
                scalar_mode(s, 2);
                for seq in 4..at {
                    output(s, seq);
                }
            }
            let edit = |cfg: &mut NativeBinauralConfig| {
                cfg.mode = 2;
                cfg.lfe_db = lfe_db;
                cfg.match_loudness = u32::from(lfe_db != 0.);
            };
            let mut scalar = native();
            edit(&mut scalar);
            let update = unsafe { reference.live.prepare_reload(&scalar) }.unwrap();
            reference.live.publish_reload(update);
            let request = file("wav", &matrix(0.75, 2400), |path| {
                let mut cfg = v3(REPLACE_PROFILES);
                cfg.base.base.brir = path;
                edit(&mut cfg.base.base);
                unsafe { changing.live.prepare_reload(cfg.ptr()) }.unwrap()
            });
            let bank = request.words[BANK_ID];
            changing.live.publish_reload(request);
            for seq in at..at + 9 {
                let actual = output(&mut changing, seq);
                let expected = output(&mut reference, seq);
                assert_eq!(
                    actual, expected,
                    "tracking={tracking}, age={age}, seq={seq}"
                );
                assert!(!changing.transition.fading());
                assert_eq!(changing.last[BANK_ID], bank);
            }
        }
    }
}

#[test]
fn reloading_the_same_head_without_a_room_keeps_the_mode_fade() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("binaural-renderer/data/sadie-h7.sofa");
    let head = CString::new(path.to_str().unwrap()).unwrap();
    for tracking in [false, true] {
        for initial in [0, 1] {
            let target = 1 - initial;
            let start = || {
                let mut cfg = v3(TRACKING);
                cfg.base.base.mode = initial;
                let mut s = if tracking {
                    unsafe { Stage::new(cfg.ptr(), false) }.unwrap()
                } else {
                    let plain = NativeBinauralConfig {
                        mode: initial,
                        ..native()
                    };
                    unsafe { Stage::new(&plain, false) }.unwrap()
                };
                for seq in 0..3 {
                    output(&mut s, seq);
                }
                scalar_mode(&s, target);
                output(&mut s, 3);
                s
            };
            let mut changing = start();
            let mut reference = start();
            let mut reload = v3(REPLACE_PROFILES);
            let mut scalar = native();
            for cfg in [&mut reload.base.base, &mut scalar] {
                cfg.mode = target;
                cfg.lfe_db = -6.;
                cfg.match_loudness = 1;
            }
            reload.base.base.sofa = head.as_ptr();
            let new = unsafe { changing.live.prepare_reload(reload.ptr()) }.unwrap();
            let update = unsafe { reference.live.prepare_reload(&scalar) }.unwrap();
            changing.live.publish_reload(new);
            reference.live.publish_reload(update);
            for seq in 4..9 {
                let actual = output(&mut changing, seq);
                assert_eq!(actual, output(&mut reference, seq));
                assert!(!changing.transition.fading());
            }
        }
    }
}

#[test]
fn reselecting_a_warming_room_keeps_its_history_and_applies_new_controls() {
    for tracking in [false, true] {
        let mut changing = stage(tracking);
        let mut reference = stage(tracking);
        for s in [&mut changing, &mut reference] {
            output(s, 0);
            s.live.publish_reload(replace(s, -0.5, 2400));
        }
        for seq in 1..=10 {
            // Reselect B after 1, 3 and 5 packets. Even when the last silent
            // sample has just been rendered, B must keep its original onset.
            if matches!(seq, 2 | 4 | 6) {
                let edit = |cfg: &mut NativeBinauralConfig| {
                    cfg.mode = 2;
                    cfg.lfe_db = if seq == 6 { -6. } else { 0. };
                    cfg.match_loudness = u32::from(seq >= 4);
                };
                let mut scalar = native();
                edit(&mut scalar);
                let update = unsafe { reference.live.prepare_reload(&scalar) }.unwrap();
                reference.live.publish_reload(update);
                let request = file("wav", &matrix(-0.5, 2400), |path| {
                    let mut cfg = v3(REPLACE_PROFILES);
                    cfg.base.base.brir = path;
                    edit(&mut cfg.base.base);
                    unsafe { changing.live.prepare_reload(cfg.ptr()) }.unwrap()
                });
                changing.live.publish_reload(request);
            }
            let actual = output(&mut changing, seq);
            let expected = output(&mut reference, seq);
            assert!(actual == expected, "tracking={tracking}, seq={seq}");
            assert_eq!(changing.last[BANK_ID], changing.live.profiles.committed());
            assert_eq!(changing.transition.fading(), seq < 7);
        }
    }
}

#[test]
fn a_reselected_cold_room_can_still_be_canceled_or_replaced() {
    for tracking in [false, true] {
        for cancel in [true, false] {
            let mut changing = stage(tracking);
            let mut reference = stage(tracking);
            for seq in 0..=12 {
                if matches!(seq, 1 | 4) {
                    changing.live.publish_reload(replace(&changing, -0.5, 2400));
                }
                if seq == 6 {
                    if cancel {
                        changing.live.publish_reload(replace(&changing, 0.5, 0));
                    } else {
                        for s in [&changing, &reference] {
                            s.live.publish_reload(replace(s, 0.25, 1200));
                        }
                    }
                }
                assert_eq!(output(&mut changing, seq), output(&mut reference, seq));
                assert_eq!(
                    changing.transition.fading(),
                    reference.transition.fading() || (1..6).contains(&seq)
                );
            }
        }
    }
}

#[test]
fn a_cold_room_can_be_superseded_or_canceled_without_ever_becoming_audible() {
    for tracking in [false, true] {
        let mut interrupted = stage(tracking);
        let mut straight = stage(tracking);
        output(&mut interrupted, 0);
        output(&mut straight, 0);
        let cold = replace(&interrupted, 0.8, 4800);
        interrupted.live.publish_reload(cold);
        assert_eq!(output(&mut interrupted, 1), output(&mut straight, 1));
        for s in [&interrupted, &straight] {
            let latest = replace(s, 0.25, 0);
            s.live.publish_reload(latest);
        }
        for seq in 2..16 {
            assert_eq!(output(&mut interrupted, seq), output(&mut straight, seq));
        }
        // A scalar reselect keeps the new file available for later use.
        let cold = replace(&interrupted, 0.8, 4800);
        interrupted.live.publish_reload(cold);
        output(&mut interrupted, 16);
        let mut edit = native();
        edit.mode = 0;
        let request = unsafe { interrupted.live.prepare_reload(&edit) }.unwrap();
        interrupted.live.publish_reload(request);
        for seq in 17..21 {
            output(&mut interrupted, seq);
        }
        assert!(!interrupted.transition.fading());
        assert_eq!(interrupted.last[0], 0);
        edit.mode = 2;
        let request = unsafe { interrupted.live.prepare_reload(&edit) }.unwrap();
        interrupted.live.publish_reload(request);
        output(&mut interrupted, 21);
        assert_eq!(interrupted.engine.warmup_frames(), 4800);
    }
}

fn decay_room() -> Vec<u8> {
    let mut wave = matrix(1., 0);
    wave.truncate(44);
    let bytes = 48_000_u32 * 16 * 4;
    wave[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
    wave[22..24].copy_from_slice(&16_u16.to_le_bytes());
    wave[28..32].copy_from_slice(&bytes.to_le_bytes());
    wave[32..34].copy_from_slice(&64_u16.to_le_bytes());
    wave[40..44].copy_from_slice(&bytes.to_le_bytes());
    for i in 0..48_000 {
        let decay = 10.0_f32.powf(-3. * i as f32 / (48_000. * 0.4));
        let v = decay + if i % 2 == 0 { 0.0001 } else { -0.0001 };
        for ch in 0..16 {
            wave.extend(
                (if ch / 2 == 3 {
                    0.
                } else if ch % 2 == 0 {
                    v
                } else {
                    0.5 * v
                })
                .to_le_bytes(),
            );
        }
    }
    wave
}

#[test]
fn measured_decay_is_applied_only_to_directional_rooms_and_can_be_cleared() {
    assert_eq!(size_of::<NativeBinauralConfigV4>(), 112);
    assert_eq!(
        std::mem::offset_of!(NativeBinauralConfigV4, decay_trim_s),
        104
    );
    assert_eq!(nsp_pipeline_binaural_capabilities() & 64, 64);
    let mut cfg = NativeBinauralConfigV4 {
        base: v3(0),
        decay_trim_s: 0.2,
        reserved: 0,
    };
    cfg.base.base.base.version = 4;
    cfg.base.base.base.size = 112;
    cfg.base.base.base.mode = 2;
    let ptr = |v: &NativeBinauralConfigV4| std::ptr::from_ref(v).cast::<NativeBinauralConfig>();
    assert!(unsafe { Stage::new(ptr(&cfg), false) }.is_err());
    file("wav", &matrix(0.5, 0), |path| {
        cfg.base.base.base.brir = path;
        assert!(unsafe { Stage::new(ptr(&cfg), false) }.is_err());
    });
    let mut trimmed = file("wav", &decay_room(), |path| {
        cfg.base.base.base.brir = path;
        for bad in [f32::NAN, -1., f32::INFINITY] {
            cfg.decay_trim_s = bad;
            assert!(unsafe { NativeBinauralConfig::read_checked(ptr(&cfg)) }.is_none());
        }
        cfg.decay_trim_s = 0.2;
        cfg.reserved = 1;
        assert!(unsafe { NativeBinauralConfig::read_checked(ptr(&cfg)) }.is_none());
        cfg.reserved = 0;
        unsafe { Stage::new(ptr(&cfg), false) }.unwrap()
    });
    let mut full = file("wav", &decay_room(), |path| {
        let mut plain = native_v2(1, 1);
        plain.base.mode = 2;
        plain.base.brir = path;
        unsafe { Stage::new(std::ptr::from_ref(&plain).cast(), false) }.unwrap()
    });
    let impulse = |s: &mut Stage| {
        output(s, 0);
        s.finish().unwrap()
    };
    let short = impulse(&mut trimmed);
    let long = impulse(&mut full);
    let energy = |x: &[f32]| {
        x[2 * 4800..2 * 9600]
            .iter()
            .map(|v| f64::from(*v).powi(2))
            .sum::<f64>()
    };
    assert!(energy(&long) > 0. && energy(&short) < 0.1 * energy(&long));
    let reset = file("wav", &decay_room(), |path| {
        let mut ordinary = v3(REPLACE_PROFILES);
        ordinary.base.base.brir = path;
        ordinary.base.base.mode = 2;
        unsafe { trimmed.live.prepare_reload(ordinary.ptr()) }.unwrap()
    });
    trimmed.live.publish_reload(reset);
    output(&mut trimmed, 1);
    assert!(trimmed.transition.fading());
}

#[test]
fn prepared_profiles_fade_after_warmup_and_preserve_lfe_once() {
    for tracking in [false, true] {
        let mut s = stage(tracking);
        output(&mut s, 0);
        let replacement = replace(&s, 0.25, 700);
        assert!(s.live.can_commit(&replacement));
        s.live.publish_reload(replacement);
        // No files exist while the transport consumes this request.
        for seq in 1..=5 {
            let block = output(&mut s, seq);
            for (i, y) in block.chunks_exact(2).enumerate() {
                let n = 480 * (seq as usize - 1) + i;
                let a = 0.5 * sample(n + 480 - 48);
                let b = if n >= 700 { 0.25 * sample(n - 700) } else { 0. };
                let t = (n + 1).saturating_sub(700).min(960) as f32 / 960.;
                let (new, old) = (std::f32::consts::FRAC_PI_2 * t).sin_cos();
                let expected = old * a + new * b;
                assert!((y[0] - (0.125 + expected)).abs() < 1e-6, "frame {n}: {y:?}");
                assert!((y[1] - (0.125 - expected)).abs() < 1e-6, "frame {n}: {y:?}");
            }
            assert_eq!(s.transition.fading(), seq <= 3);
        }
    }
}

#[test]
fn rapid_reselection_coalesces_and_bad_assets_never_replace_current_output() {
    let mut s = stage(false);
    output(&mut s, 0);
    let stale = replace(&s, 0.9, 0);
    let first = replace(&s, 0.3, 0);
    s.live.publish_reload(first);
    assert!(!s.live.can_commit(&stale));
    let first_id = s.live.profiles.committed();
    output(&mut s, 1);
    assert!(s.transition.fading());
    let mut last = 0;
    for gain in [0.4, 0.2, 0.125] {
        let request = replace(&s, gain, 0);
        last = request.words[BANK_ID];
        s.live.publish_reload(request);
    }
    for seq in 2..=3 {
        output(&mut s, seq);
        assert_eq!(s.last[BANK_ID], first_id);
    }
    for seq in 4..=6 {
        output(&mut s, seq);
        assert_eq!(s.last[BANK_ID], last);
    }
    assert!(!s.transition.fading());
    for (ext, bytes) in [("wav", &b"truncated"[..]), ("sofa", &matrix(0.5, 0)[..])] {
        file(ext, bytes, |path| {
            let mut bad = v3(REPLACE_PROFILES);
            bad.base.base.brir = path;
            assert!(unsafe { s.live.prepare_reload(bad.ptr()) }.is_err());
        });
    }
    let data = output(&mut s, 7);
    assert_eq!(s.live.profiles.committed(), last);
    for (i, y) in data.chunks_exact(2).enumerate() {
        let value = sample(i + 432) * 0.125;
        assert_eq!(y, [0.125 + value, 0.125 - value]);
    }
}

#[test]
fn mixed_ffi_discards_or_rejects_overtaken_file_preparations_before_dsp_publication() {
    use crate::output_processing::Config;
    unsafe extern "C" fn sink(
        _: *mut c_void,
        _: u64,
        _: *const f32,
        _: u32,
        _: u32,
        _: u32,
        token: *mut c_void,
        release: crate::output_pool::Release,
    ) -> i32 {
        unsafe { release(token) };
        0
    }
    let pipe = Handle::new(&native(), 0, 0);
    let core = unsafe { &*pipe.0.cast::<Pipeline>() };
    let live = unsafe { control(pipe.0) }.unwrap();
    let initial = Config {
        channels: 2,
        master: 1.,
        limiter: 0,
        lookahead_frames: 0,
        ..Config::default()
    };
    assert_eq!(
        unsafe { nsp_pipeline_set_native_pool_output(pipe.0, &initial, Some(sink), null_mut()) },
        0
    );
    let prepare = |master, asset: *const c_char| {
        let config = Config { master, ..initial };
        let mut hp = v3(REPLACE_PROFILES);
        hp.base.base.sofa = asset;
        let mixed = NativeOutputReloadConfig {
            size: size_of::<NativeOutputReloadConfig>() as u32,
            version: 4,
            dsp: &config,
            binaural: hp.ptr(),
        };
        let mut handle = null_mut();
        let rc = unsafe {
            nsp_pipeline_prepare_output_reload(
                pipe.0,
                std::ptr::from_ref(&mixed).cast(),
                null(),
                &mut handle,
            )
        };
        assert_eq!(handle.is_null(), rc != 0);
        (rc, handle)
    };
    let fixture = include_bytes!("../../../binaural-renderer/tests/data/phase0.sofa");
    let (rc, old) = file("sofa", fixture, |p| prepare(0.25, p));
    assert_eq!(rc, 0);
    let (rc, discarded) = prepare(0.75, null());
    assert_eq!(rc, 0);
    unsafe { nsp_pipeline_discard_output_reload(discarded) };
    assert_eq!(live.profiles.committed(), 0);
    let (rc, new) = file("sofa", fixture, |p| prepare(0.5, p));
    assert_eq!(rc, 0);
    assert_eq!(unsafe { nsp_pipeline_commit_output_reload(new) }, 0);
    let revision = live.profiles.committed();
    assert_eq!(
        unsafe { nsp_pipeline_commit_output_reload(old) },
        ERR_INVALID_BINAURAL_CONFIG
    );
    assert_eq!(
        file("sofa", b"bad", |p| prepare(0.1, p)).0,
        ERR_BINAURAL_SOFA_PARSE_FAILED
    );
    assert_eq!(live.profiles.committed(), revision);
    // A slow file preparation must also yield to a newer *scalar* edit.
    let (rc, late) = prepare(0.1, null());
    assert_eq!(rc, 0);
    let mut scalar = native();
    scalar.order = 4;
    assert_eq!(
        unsafe { nsp_pipeline_update_binaural_config(pipe.0, &scalar) },
        0
    );
    assert_eq!(
        unsafe { nsp_pipeline_commit_output_reload(late) },
        ERR_INVALID_BINAURAL_CONFIG
    );
    assert_eq!(live.settings.read().unwrap()[3], 4);
    assert_eq!(live.profiles.committed(), revision);
    let mut binding = core.pool_sink.lock().unwrap();
    let processor = binding.as_mut().unwrap().native.as_mut().unwrap();
    let mut pcm = [0.; 960];
    for _ in 0..8 {
        pcm.fill(0.25);
        processor.process(&mut pcm).unwrap();
    }
    assert_eq!(pcm[959], 0.125);
}
