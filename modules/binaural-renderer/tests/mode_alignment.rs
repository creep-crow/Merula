//! Public stereo output only. A centred source removes intentional interaural
//! offsets, leaving the transport delay and the mode transition visible.
use nsp_binaural::{
    BedChannel, BedSlice, BinauralConfig, BinauralEngine,
    BinauralMode::{self, DynamicHybridSpatial, MeasuredControlRoomBrir, ReferenceCrossfeed},
    ObjectSlice, SceneFrame,
    room::MeasuredRoom,
};
use std::f64::consts::TAU;

const FS: usize = 48_000;
const N: usize = 480;
const WINDOW: usize = FS / 500;

fn config(mode: BinauralMode) -> BinauralConfig {
    let mut cfg = BinauralConfig {
        mode,
        block_frames: N,
        equal_loudness_match: false,
        ..BinauralConfig::reference()
    };
    cfg.hybrid.externalization = 0.;
    cfg
}

fn render(engine: &mut BinauralEngine, input: &[f32; N]) -> [[f32; 2]; N] {
    render_centre(engine, input, false)
}

fn render_centre(engine: &mut BinauralEngine, input: &[f32; N], direct: bool) -> [[f32; 2]; N] {
    let objects = [ObjectSlice {
        slot_id: 0,
        generation: 1,
        raw_xyz_m: [0., 0., -1.],
        gain: 1.,
        pcm: input,
    }];
    let beds = [BedSlice {
        channel: BedChannel::FrontCenter,
        pcm: input,
    }];
    let frame = SceneFrame {
        frames: N,
        seq: 0,
        discontinuity: false,
        objects: if direct { &objects } else { &[] },
        beds: if direct { &[] } else { &beds },
        lfe: None,
    };
    let (mut l, mut r) = ([f32::NAN; N], [f32::NAN; N]);
    engine.process_block(&frame, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    std::array::from_fn(|i| [l[i], r[i]])
}

// The tone fits both the block and the 2 ms measurement window exactly.
// Its per-ear RMS after constant-power centre panning is 0.25.
fn tone(hz: usize) -> [f32; N] {
    std::array::from_fn(|i| (0.5 * (TAU * hz as f64 * (i + 1) as f64 / FS as f64).cos()) as f32)
}

fn rms(y: &[[f32; 2]], ear: usize) -> f64 {
    (y.iter().map(|v| f64::from(v[ear]).powi(2)).sum::<f64>() / y.len() as f64).sqrt()
}

#[test]
fn front_centre_impulse_keeps_the_same_arrival_across_a_block_boundary() {
    for (mode, direct) in [
        (ReferenceCrossfeed, false),
        (DynamicHybridSpatial, true),
        (DynamicHybridSpatial, false),
        (MeasuredControlRoomBrir, false),
    ] {
        let mut e = BinauralEngine::with_room(
            config(mode),
            Default::default(),
            Some(Box::new(DelayedRoom::new(0))),
        )
        .unwrap();
        let mut impulse = [0.; N];
        impulse[N - 1] = 1.;
        let before = render_centre(&mut e, &impulse, direct);
        assert!(
            before.iter().all(|v| *v == [0.; 2]),
            "early output in {mode:?}"
        );
        assert!(e.tail_frames() >= FS / 1000);
        let mut tail = render_centre(&mut e, &[0.; N], direct).to_vec();
        tail.extend(render_centre(&mut e, &[0.; N], direct));
        for ear in 0..2 {
            let expected = FS / 1000 - 1;
            if mode != DynamicHybridSpatial || direct {
                let onset = tail.iter().position(|v| v[ear].abs() > 1e-5);
                assert_eq!(onset, Some(expected), "{mode:?}, ear {ear}");
            }
            // The shared decoder FIR can contain energy on both sides
            // of its time origin. Check its peak and signed DC group
            // delay against the 1 ms contract, including the release.
            let peak = tail
                .iter()
                .enumerate()
                .max_by(|a, b| a.1[ear].abs().total_cmp(&b.1[ear].abs()))
                .unwrap()
                .0;
            assert_eq!(peak, expected, "{mode:?} direct={direct}, ear {ear}");
            let dc = tail.iter().map(|v| f64::from(v[ear])).sum::<f64>();
            let moment = tail
                .iter()
                .enumerate()
                .map(|(i, v)| i as f64 * f64::from(v[ear]))
                .sum::<f64>();
            assert!(
                (moment / dc - expected as f64).abs() < 0.05,
                "{mode:?} direct={direct}, ear {ear}, first moment {}",
                moment / dc
            );
        }
    }
}

#[test]
fn switching_crossfeed_and_spatial_does_not_comb_a_centred_tone() {
    for hz in [500, 1000, 1500, 2000] {
        let x = tone(hz);
        let mut e = BinauralEngine::new(config(ReferenceCrossfeed), Default::default()).unwrap();
        render(&mut e, &x);
        for mode in [DynamicHybridSpatial, ReferenceCrossfeed] {
            assert!(e.update(&config(mode)));
            let y: Vec<_> = (0..4).flat_map(|_| render(&mut e, &x)).collect();
            for ear in 0..2 {
                let levels = y
                    .windows(WINDOW)
                    .step_by(WINDOW / 2)
                    .map(|window| 20. * (rms(window, ear) / 0.25).log10());
                let trough = levels.clone().fold(f64::INFINITY, f64::min);
                let peak = levels.fold(f64::NEG_INFINITY, f64::max);
                // A correlated cos/sin fade reaches +3.01 dB. Check that the
                // transition actually ran as well as bounding cancellation.
                assert!(
                    trough >= -1.0 && (2.5..=3.2).contains(&peak),
                    "{hz} Hz to {mode:?}, ear {ear}, range {trough:.2} to {peak:.2} dB"
                );
            }
        }
    }
}

// Two independent diagonal BRIR impulses at half amplitude. Changing the
// steady gain makes a refused or indefinitely postponed switch observable.
struct DelayedRoom {
    history: Vec<[f32; 2]>,
    onset: usize,
    pos: usize,
}

impl DelayedRoom {
    fn new(delay: usize) -> Self {
        Self {
            history: vec![[0.; 2]; delay],
            onset: delay,
            pos: 0,
        }
    }
}

impl MeasuredRoom for DelayedRoom {
    fn reset(&mut self) {
        self.history.fill([0.; 2]);
        self.pos = 0;
    }
    fn tail_frames(&self) -> usize {
        self.history.len()
    }
    fn process(&mut self, stereo: &mut [[f32; 2]]) {
        for v in stereo {
            let len = self.history.len();
            let direct = if self.onset == 0 {
                *v
            } else {
                self.history[(self.pos + len - self.onset) % len]
            };
            let echo = if len > self.onset {
                self.history[self.pos]
            } else {
                [0.; 2]
            };
            if len != 0 {
                self.history[self.pos] = *v;
                self.pos = (self.pos + 1) % len;
            }
            *v = std::array::from_fn(|ear| 0.5 * direct[ear] + 0.25 * echo[ear]);
        }
    }
}

#[test]
fn cold_brir_with_leading_silence_cannot_mute_an_ongoing_programme() {
    // Both delays exceed the 20 ms fade and are whole cycles of the stimulus.
    let x = tone(1000);
    for delay in [3 * N, 6 * N] {
        let mut e = BinauralEngine::with_room(
            config(ReferenceCrossfeed),
            Default::default(),
            Some(Box::new(DelayedRoom::new(delay))),
        )
        .unwrap();
        for _ in 0..8 {
            render(&mut e, &x);
        }
        for (target, expected) in [
            (MeasuredControlRoomBrir, 0.125),
            (ReferenceCrossfeed, 0.25),
            (MeasuredControlRoomBrir, 0.125),
        ] {
            assert!(e.update(&config(target)));
            let y: Vec<_> = (0..16).flat_map(|_| render(&mut e, &x)).collect();
            for ear in 0..2 {
                let min = y
                    .chunks_exact(WINDOW)
                    .map(|w| rms(w, ear))
                    .fold(f64::INFINITY, f64::min);
                assert!(
                    min >= 0.12,
                    "delay {delay}, {target:?}, ear {ear}, minimum RMS {min}"
                );
                assert!((rms(&y[y.len() - N..], ear) - expected).abs() < 1e-5);
            }
            assert!(!e.metrics().mode_xfade_active);
        }
    }
}

#[test]
fn cancelling_brir_warmup_cannot_replay_a_late_echo_on_reactivation() {
    let mut room = DelayedRoom::new(3 * N);
    room.history.resize(10 * N, [0.; 2]);
    let mut e = BinauralEngine::with_room(
        config(ReferenceCrossfeed),
        Default::default(),
        Some(Box::new(room)),
    )
    .unwrap();
    let mut impulse = [0.; N];
    impulse[0] = 1.;
    assert!(e.update(&config(MeasuredControlRoomBrir)));
    let y = render(&mut e, &impulse);
    assert!(y.iter().any(|v| v[0] > 0.5));
    assert!(e.metrics().mode_xfade_active);
    // Abort 10 ms into the 30 ms predelay. Stay dry for longer than the
    // entire impulse duration, then re-enable the measured room on silence.
    for mode in [ReferenceCrossfeed, MeasuredControlRoomBrir] {
        assert!(e.update(&config(mode)));
        for block in 0..15 {
            let y = render(&mut e, &[0.; N]);
            let peak = y.iter().flatten().map(|x| x.abs()).fold(0., f32::max);
            assert!(peak < 1e-6, "{mode:?}, block {block}, stale peak {peak}");
        }
        assert!(!e.metrics().mode_xfade_active);
    }
}

#[test]
fn changing_a_large_room_moves_the_reflection_at_both_distances() {
    // With a centred listener in a cubic room the first wall return travels
    // one room width. Allow for interaural offsets and sample rounding.
    for width in [17, 30] {
        let mut cfg = config(DynamicHybridSpatial);
        cfg.hybrid.externalization = 1.;
        cfg.hybrid.room_dims_m = [width as f32; 3];
        let mut e = BinauralEngine::new(cfg, Default::default()).unwrap();
        let mut impulse = [0.; N];
        impulse[0] = 1.;
        let mut y = render(&mut e, &impulse).to_vec();
        for _ in 1..10 {
            y.extend(render(&mut e, &[0.; N]));
        }
        let expected = width * FS / 343 + FS / 1000;
        for ear in 0..2 {
            let arrival = y[N..]
                .iter()
                .position(|v| v[ear].abs() > 1e-5)
                .expect("room produced no reflection")
                + N;
            assert!(
                arrival.abs_diff(expected) <= 24,
                "{width} m, ear {ear}: expected {expected}, got {arrival}"
            );
        }
    }
}
