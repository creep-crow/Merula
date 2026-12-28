// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Standalone contracts for the prepared OLR route. No driver or audio device required.
use aom_roar::*;
use std::alloc::{GlobalAlloc, Layout as AllocLayout, System};
use std::cell::Cell;

struct Counter;
thread_local! {
    static COUNTS: Cell<Option<(u64,u64)>> = const { Cell::new(None) };
}
// SAFETY: Account only on the measured thread and forward every operation
// unchanged to System. The constant-initialized TLS cell cannot allocate.
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: AllocLayout) -> *mut u8 {
        let _ = COUNTS.try_with(|c| {
            if let Some((a, d)) = c.get() {
                c.set(Some((a + 1, d)));
            }
        });
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: AllocLayout) {
        let _ = COUNTS.try_with(|c| {
            if let Some((a, d)) = c.get() {
                c.set(Some((a, d + 1)));
            }
        });
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counter = Counter;
const LAYOUTS: [OutputLayout; 7] = [
    OutputLayout::Layout512,
    OutputLayout::Layout514,
    OutputLayout::Layout712,
    OutputLayout::Layout714,
    OutputLayout::Layout716,
    OutputLayout::Layout914,
    OutputLayout::Layout916,
];
const BED: u32 = 4096;
fn renderer(
    layout: OutputLayout,
    n: Samples,
    prepared: bool,
    objects: usize,
    grouped: bool,
    bed: bool,
) -> RoarRenderer {
    let cfg = Config::new(layout, n, SampleRate::new(48000).unwrap()).unwrap();
    let mut r = RoarRenderer::create(&cfg).unwrap();
    r.set_object_position_metadata_unit_to_process(n).unwrap();
    if prepared {
        r.prepare_olr_geometry().unwrap();
    }
    let group = r.add_audio_group().unwrap();
    if grouped {
        let element =
            AudioElementConfig::ObjectBased(ObjectBasedConfig::new_nsp_olr_batch(objects).unwrap());
        r.add_element(group, 1, &element).unwrap();
    } else {
        for id in 1..=objects as u32 {
            let element = AudioElementConfig::ObjectBased(ObjectBasedConfig::new(1, None).unwrap());
            r.add_element(group, id, &element).unwrap();
        }
    }
    if bed {
        let element = AudioElementConfig::ChannelBased(ChannelBasedConfig {
            layout: InputLayout::Layout714,
            downmix_info: None,
            rendering_config: None,
        });
        r.add_element(group, BED, &element).unwrap();
    }
    r
}
fn coord(frame: usize, index: usize) -> CartesianCoordinate {
    let x = (frame * 23 + index * 7) % 31;
    let y = (frame * 19 + index * 11) % 37;
    let z = (frame * 13 + index * 17) % 21;
    CartesianCoordinate::new(
        (x as f32 - 15.) / 16.,
        (y as f32 - 18.) / 19.,
        (z as f32 - 10.) / 11.,
    )
    .unwrap()
}
fn signal(frame: usize, index: usize, samples: usize) -> Vec<f32> {
    (0..samples)
        .map(|i| {
            if frame % 12 == 7 || (frame + index) % 9 == 5 {
                return if i % 2 == 1 { 0. } else { -0. };
            }
            match (i + 3 * index) % 23 {
                0 => f32::from_bits(1),
                1 => f32::MIN_POSITIVE,
                _ => (((i * 7 + index * 13 + frame * 3) % 127) as f32 - 63.) / 8192.,
            }
        })
        .collect()
}
fn whole_frame(
    objects: usize,
    frame: usize,
    prepared: bool,
    grouped: bool,
    sparse: bool,
    r: &mut RoarRenderer,
) -> Vec<f32> {
    let layout = r.config().output_layout();
    let n = r.config().samples_per_channel();
    let samples = n.value() as usize;
    let channels = layout.channels().get();
    let pcm: Vec<_> = (0..objects + 12)
        .map(|i| signal(frame, i, samples))
        .collect();
    let refs: Vec<_> = pcm.iter().map(Vec::as_slice).collect();
    let mut ids: Vec<_> = (0..objects)
        .filter(|i| !sparse || !(frame + i).is_multiple_of(5))
        .collect();
    if sparse && !frame.is_multiple_of(2) {
        ids.reverse();
    }
    let mut inputs = Vec::with_capacity(objects + 1);
    let positions: Vec<_> = ids.iter().map(|&i| coord(frame, i)).collect();
    if grouped {
        inputs.push((
            1,
            PlanarBufferRef::new(&refs[..objects], objects, n).unwrap(),
        ));
    } else {
        for &i in &ids {
            inputs.push((
                i as u32 + 1,
                PlanarBufferRef::new(&refs[i..=i], 1, n).unwrap(),
            ));
        }
    }
    if !sparse || frame % 4 != 3 || inputs.is_empty() {
        inputs.push((BED, PlanarBufferRef::new(&refs[objects..], 12, n).unwrap()));
    }
    let mut single = ObjectPosition::Cartesian(Vec::with_capacity(1));
    let all = ObjectPosition::Cartesian(positions);
    let mut out = vec![f32::NAN; samples * channels];
    let mut slices: Vec<_> = out.chunks_exact_mut(samples).collect();
    let mut y = PlanarBufferMut::new(&mut slices, channels, n).unwrap();
    if prepared && !grouped {
        COUNTS.with(|c| c.set(Some((0, 0))));
    }
    if grouped {
        r.update_element_positions(1, &all, n).unwrap();
    } else {
        if sparse && frame % 17 == 9 {
            r.reset_olr_element(1).unwrap();
        }
        let ObjectPosition::Cartesian(positions) = &all else {
            unreachable!()
        };
        for (&i, &p) in ids.iter().zip(positions.iter()) {
            if let ObjectPosition::Cartesian(v) = &mut single {
                v.clear();
                v.push(p);
            }
            r.update_element_positions(i as u32 + 1, &single, n)
                .unwrap();
        }
    }
    if sparse {
        r.render_olr_sparse(&inputs, &mut y).unwrap();
    } else {
        r.render(&inputs, &mut y).unwrap();
    }
    if prepared && !grouped {
        let counts = COUNTS.with(|c| c.take()).unwrap();
        assert_eq!(
            counts,
            (0, 0),
            "callback {layout:?}/{samples}/{objects}/{frame}"
        );
    }
    assert!(out.iter().all(|x| x.is_finite()));
    out
}

#[test]
fn prepared_sparse_and_stable_batch_match_the_generic_mixer() {
    // Verify that both hooks are connected before measuring zero activity.
    COUNTS.with(|c| c.set(Some((0, 0))));
    drop(std::hint::black_box(Box::new(1_u32)));
    assert_eq!(COUNTS.with(|c| c.take()), Some((1, 1)));
    for layout in LAYOUTS {
        for (frames, objects) in [(7, 1), (32, 128), (120, 4), (480, 32), (960, 2)] {
            let n = Samples::new(frames).unwrap();
            for sparse in [false, true] {
                let mut direct = renderer(layout, n, true, objects, false, true);
                let mut queued = renderer(layout, n, false, objects, false, true);
                let mut batch = renderer(layout, n, true, objects, true, true);
                for frame in 0..24 {
                    let expected = whole_frame(objects, frame, false, false, sparse, &mut queued);
                    let actual = whole_frame(objects, frame, true, false, sparse, &mut direct);
                    for (i, (&a, &b)) in actual.iter().zip(expected.iter()).enumerate() {
                        assert_eq!(
                            a.to_bits(),
                            b.to_bits(),
                            "{layout:?}/{frames}/{objects}/{frame}/{i} sparse={sparse}: {a:?} {b:?}"
                        );
                    }
                    if !sparse {
                        let grouped = whole_frame(objects, frame, true, true, false, &mut batch);
                        for (i, (&a, &b)) in grouped.iter().zip(expected.iter()).enumerate() {
                            assert_eq!(
                                a.to_bits(),
                                b.to_bits(),
                                "batch {layout:?}/{frames}/{objects}/{frame}/{i}: {a:?} {b:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
#[test]
fn extension_bed_channel_identity_and_silent_extra_speakers() {
    for (layout, destinations) in [
        (
            OutputLayout::Layout716,
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        ),
        (
            OutputLayout::Layout914,
            [6, 7, 2, 3, 8, 9, 4, 5, 10, 11, 12, 13],
        ),
    ] {
        let n = Samples::new(32).unwrap();
        let mut r = renderer(layout, n, true, 0, false, true);
        let bed: [[f32; 32]; 12] = std::array::from_fn(|i| [(i + 1) as f32; 32]);
        let refs = bed.each_ref().map(|v| &v[..]);
        let inputs = [(BED, PlanarBufferRef::new(&refs, 12, n).unwrap())];
        let mut out = [[f32::NAN; 32]; 14];
        let mut slices = out.each_mut().map(|v| &mut v[..]);
        r.render(
            &inputs,
            &mut PlanarBufferMut::new(&mut slices, 14, n).unwrap(),
        )
        .unwrap();
        for (i, channel) in out.iter().enumerate() {
            let value = destinations
                .iter()
                .position(|&d| d == i)
                .map_or(0., |j| (j + 1) as f32);
            assert_eq!(*channel, [value; 32]);
        }
    }
}
#[test]
fn batch_limits_and_binaural_separation() {
    assert!(ObjectBasedConfig::new_nsp_olr_batch(0).is_err());
    assert!(ObjectBasedConfig::new_nsp_olr_batch(129).is_err());
    assert!(ObjectBasedConfig::new(3, None).is_err());
    let n = Samples::new(480).unwrap();
    let mut r = renderer(OutputLayout::Binaural, n, false, 0, false, false);
    assert!(r.prepare_olr_geometry().is_err());
    let element = AudioElementConfig::ObjectBased(ObjectBasedConfig::new_nsp_olr_batch(3).unwrap());
    assert!(r.add_element(r.active_groups()[0], 1, &element).is_err());
    let mut outputs = [&mut [0.; 480][..], &mut [0.; 480][..]];
    assert!(
        r.render_olr_sparse(&[], &mut PlanarBufferMut::new(&mut outputs, 2, n).unwrap())
            .is_err()
    );
}
