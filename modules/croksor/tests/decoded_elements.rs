//! Offline decoded element handoff. Both backends borrow the same ACN, bed
//! and object planes. This does not parse an IAMF bitstream or use a device.
use aom_roar::*;
use nsp_binaural::{
    BedChannel, BedSlice, BinauralConfig, BinauralEngine, DecoderMode, HoaSceneSlice, ObjectSlice,
    SceneFrame,
};
const N: usize = 480;
const ORDERS: [HighOrderAmbisonics; 5] = [
    HighOrderAmbisonics::Zoa,
    HighOrderAmbisonics::Order1,
    HighOrderAmbisonics::Order2,
    HighOrderAmbisonics::Order3,
    HighOrderAmbisonics::Order4,
];
const LIMIT: f64 = 3.162277660168379e-6;
const MIX: u8 = 7;
const CHANNEL: u8 = 1;
const SCENE: u8 = 2;
const OBJECT: u8 = 4;
const WIDTH: usize = 28;
type Speaker = [[f32; N]; 12];
type Ears = [[f32; N]; 2];

struct Renderers {
    olr: RoarRenderer,
    pos: ObjectPosition,
    headphones: BinauralEngine,
    speaker: Box<Speaker>,
    ears: Box<Ears>,
}

impl Renderers {
    fn new(order: HighOrderAmbisonics, layout: InputLayout, decoder: DecoderMode) -> Self {
        let n = Samples::new(N as u32).unwrap();
        let cfg = Config::new(OutputLayout::Layout714, n, SampleRate::new(48000).unwrap()).unwrap();
        let mut olr = RoarRenderer::create(&cfg).unwrap();
        olr.set_object_position_metadata_unit_to_process(n).unwrap();
        olr.prepare_olr_geometry().unwrap();
        let g = olr.add_audio_group().unwrap();
        olr.add_element(
            g,
            1,
            &AudioElementConfig::ChannelBased(ChannelBasedConfig {
                layout,
                downmix_info: None,
                rendering_config: None,
            }),
        )
        .unwrap();
        olr.add_element(
            g,
            2,
            &AudioElementConfig::SceneBased(SceneBasedConfig {
                order,
                rendering_config: None,
            }),
        )
        .unwrap();
        olr.add_element(
            g,
            3,
            &AudioElementConfig::ObjectBased(ObjectBasedConfig::new(1, None).unwrap()),
        )
        .unwrap();
        let mut cfg = BinauralConfig {
            equal_loudness_match: false,
            ..Default::default()
        };
        cfg.hybrid.externalization = 0.;
        cfg.hybrid.hoa_order = 4;
        cfg.hybrid.decoder = decoder;
        cfg.hybrid.max_direct_objects = 1;
        let mut headphones = BinauralEngine::new(cfg, Default::default()).unwrap();
        headphones.prepare_hoa_input().unwrap();
        Self {
            olr,
            pos: ObjectPosition::Cartesian(Vec::with_capacity(1)),
            headphones,
            speaker: Box::new([[0.; N]; 12]),
            ears: Box::new([[0.; N]; 2]),
        }
    }

    fn render(&mut self, planes: &[&[f32]], order: HighOrderAmbisonics, seq: u64, which: u8) {
        let n = Samples::new(N as u32).unwrap();
        let (field, rest) = planes.split_at(order.channels().get());
        let (source, bed) = rest.split_at(1);
        let xyz = [if seq.is_multiple_of(2) { 0.6 } else { -0.6 }, 0., -0.8];
        let mut inputs = [
            (1, PlanarBufferRef::new(bed, bed.len(), n).unwrap()),
            (2, PlanarBufferRef::new(field, field.len(), n).unwrap()),
            (3, PlanarBufferRef::new(source, source.len(), n).unwrap()),
        ];
        let mut slices = self.speaker.each_mut().map(|c| &mut c[..]);
        let mut out = PlanarBufferMut::new(&mut slices, 12, n).unwrap();
        if which & OBJECT != 0 {
            if seq == 6 {
                self.olr.reset_olr_element(3).unwrap();
            }
            let ObjectPosition::Cartesian(p) = &mut self.pos else {
                unreachable!()
            };
            p.clear();
            p.push(CartesianCoordinate::new(xyz[0] as f32, -xyz[2] as f32, xyz[1] as f32).unwrap());
            self.olr.update_element_positions(3, &self.pos, n).unwrap();
        }
        if which == MIX {
            if !seq.is_multiple_of(2) {
                inputs.reverse();
            }
            self.olr.render_olr_sparse(&inputs, &mut out).unwrap();
        } else {
            let index = which.trailing_zeros() as usize;
            self.olr
                .render_olr_sparse(&inputs[index..=index], &mut out)
                .unwrap();
        }
        let object = ObjectSlice {
            slot_id: 3,
            generation: 1 + u64::from(seq >= 6),
            raw_xyz_m: xyz,
            gain: 1.,
            pcm: source[0],
        };
        let acn = HoaSceneSlice {
            order: order as u8,
            channels: field,
            gain: 1.,
        };
        let channels: [BedSlice<'_>; 12] = std::array::from_fn(|i| BedSlice {
            channel: BedChannel::BED_714[i],
            pcm: bed.get(i).copied().unwrap_or_default(),
        });
        let frame = SceneFrame {
            seq,
            frames: N,
            discontinuity: false,
            objects: if which & OBJECT != 0 {
                std::slice::from_ref(&object)
            } else {
                &[]
            },
            beds: if which & CHANNEL != 0 {
                &channels[..bed.len()]
            } else {
                &[]
            },
            lfe: None,
        };
        let fields = if which & SCENE != 0 {
            std::slice::from_ref(&acn)
        } else {
            &[]
        };
        let [l, r] = self.ears.as_mut();
        self.headphones
            .process_block_with_hoa(&frame, fields, l, r)
            .unwrap();
    }
}
fn check<const M: usize>(mix: &[[f32; N]; M], solo: [&[[f32; N]; M]; 3]) -> f64 {
    let mut error = 0_f64;
    for i in 0..M {
        for j in 0..N {
            let expected = solo.iter().map(|p| f64::from(p[i][j])).sum::<f64>();
            let diff = (f64::from(mix[i][j]) - expected).abs();
            assert!(diff.is_finite());
            error = error.max(diff);
        }
    }
    error
}
#[test]
fn decoded_elements_share_audio_and_remain_additive() {
    for order in ORDERS {
        let layout = if order.channels().get() <= 9 {
            InputLayout::Layout714
        } else {
            InputLayout::Stereo
        };
        let width = order.channels().get() + 1 + layout.channels().get();
        assert!(width <= WIDTH);
        for decoder in [DecoderMode::BiMagLs, DecoderMode::MagLsPc] {
            let mut all = Renderers::new(order, layout, decoder);
            let mut solo = [CHANNEL, SCENE, OBJECT].map(|_| Renderers::new(order, layout, decoder));
            let mut worst = [0_f64; 2];
            let mut audio = Box::new([[0_f32; N]; WIDTH]);
            for seq in 0..12 {
                for (i, plane) in audio[..width].iter_mut().enumerate() {
                    plane.fill(0.);
                    let at = (i * 31 + seq * 59) % N;
                    plane[at] = if i.is_multiple_of(2) { 0.06 } else { -0.04 };
                    plane[N - 1 - i % 4] = -0.02;
                }
                let planes = audio.each_ref().map(|p| &p[..]);
                let planes = &planes[..width];
                all.render(planes, order, seq as u64, MIX);
                for (r, flag) in solo.iter_mut().zip([CHANNEL, SCENE, OBJECT]) {
                    r.render(planes, order, seq as u64, flag);
                    assert!(r.speaker.iter().flatten().any(|x| x.abs() > 1e-5));
                    assert!(r.ears.iter().flatten().any(|x| x.abs() > 1e-5));
                }
                worst[0] = worst[0].max(check(
                    &all.speaker,
                    solo.each_ref().map(|r| r.speaker.as_ref()),
                ));
                worst[1] = worst[1].max(check(&all.ears, solo.each_ref().map(|r| r.ears.as_ref())));
                assert_eq!(all.headphones.metrics().active_direct_objects, 1);
                assert_eq!(all.headphones.metrics().overflow_hoa_objects, 0);
            }
            eprintln!("{decoder:?}/{order:?}/{width} OLR and ear errors {worst:?}");
            assert!(worst.iter().all(|&x| x < LIMIT));
        }
    }
}
