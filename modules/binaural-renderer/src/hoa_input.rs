//! Native, already decoded far-field ACNs alongside objects and beds.
//! Element decoding and format conversion belong to the producer.

use crate::{
    BinauralEngine, BinauralError, BinauralMode, DecoderMode, HoaSceneSlice, MAX_GAIN,
    MAX_HOA_INPUT_PLANES, SceneFrame, assets, valid_pcm,
};

impl BinauralEngine {
    /// Opt in to native HOA on the control thread before starting playback.
    ///
    /// MagLS-PC accepts the ACNs directly. BiMagLS relies on known source
    /// directions for its ear-specific delays. For arbitrary fields this
    /// prepares one dedicated MagLS-PC bus from the same head instead.
    /// Calling again preserves all filter history. Ordinary object-only
    /// sessions never need to call this method.
    pub fn prepare_hoa_input(&mut self) -> Result<(), BinauralError> {
        if self.config.hybrid.decoder == DecoderMode::BiMagLs && self.native_bus.is_none() {
            let bus = assets::native_bus(
                &self.head,
                self.config.block_frames,
                self.config.hybrid.hoa_order,
            )?;
            self.native_bus = Some(Box::new(bus));
        }
        Ok(())
    }

    /// Render one scene plus borrowed ACN/SN3D fields in hybrid mode.
    ///
    /// Native inputs use the same pose, common delay and output gain as
    /// the object mix. They have no assumed point, distance or room send.
    /// Orders 0 through the configured decoder order are supported. Higher
    /// orders must be explicitly downmixed by the producer or the decoder
    /// updated before submission. No ACNs are silently discarded.
    ///
    /// Nonempty input requires a ready decoder (see [Self::prepare_hoa_input])
    /// and a settled hybrid mode. The total plane count may not exceed
    /// [MAX_HOA_INPUT_PLANES]. A discontinuity starts at the configured
    /// target immediately. Omitting all fields is identical to calling
    /// [Self::process_block] and drains earlier contributions normally.
    pub fn process_block_with_hoa(
        &mut self,
        scene: &SceneFrame<'_>,
        hoa_scenes: &[HoaSceneSlice<'_>],
        l: &mut [f32],
        r: &mut [f32],
    ) -> Result<(), BinauralError> {
        if !hoa_scenes.is_empty() {
            self.validate_hoa(hoa_scenes, scene.discontinuity)?;
        }
        self.render_scene::<true>(scene, hoa_scenes, l, r)
    }

    // Reject the entire frame before route staging, reset, pose or output
    // writes. Bound validation and mixing by the existing scene input budget
    // in mono planes, independently of the order mix.
    fn validate_hoa(
        &self,
        scenes: &[HoaSceneSlice<'_>],
        discontinuity: bool,
    ) -> Result<(), BinauralError> {
        let config = &self.config;
        if config.mode != BinauralMode::DynamicHybridSpatial
            || (!discontinuity && self.mixer.fading())
            || (config.hybrid.decoder == DecoderMode::BiMagLs && self.native_bus.is_none())
        {
            return Err(BinauralError::InvalidScene);
        }
        let mut budget = MAX_HOA_INPUT_PLANES;
        for scene in scenes {
            if scene.order > config.hybrid.hoa_order
                || scene.channels.len() != (usize::from(scene.order) + 1).pow(2)
                || scene.channels.len() > budget
            {
                return Err(BinauralError::InvalidScene);
            }
            budget -= scene.channels.len();
            if !scene.gain.is_finite() || scene.gain.abs() > MAX_GAIN {
                return Err(BinauralError::NonFiniteInput);
            }
            for &plane in scene.channels {
                if plane.len() != config.block_frames {
                    return Err(BinauralError::InvalidFrameLength {
                        expected: config.block_frames,
                        got: plane.len(),
                    });
                }
                if !valid_pcm(plane) {
                    return Err(BinauralError::NonFiniteInput);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BinauralConfig, HrtfProvider, hoa_bus::PREPARED_RADIUS, solver};
    use std::sync::Arc;

    // Independent time-domain check at the nominal head radius. No ACN
    // interpolation, rotation, gain matching, column folding or FFT in the
    // reference. Exercise the last frame of a prime-length block so most of
    // every measured impulse must arrive through the ordinary, empty API.
    #[test]
    fn h7_native_acns_and_complete_tails_match_the_finite_magls_columns() {
        const N: usize = 127;
        let empty = SceneFrame {
            seq: 0,
            frames: N,
            discontinuity: false,
            objects: &[],
            beds: &[],
            lfe: None,
        };
        let mut impulse = [0.; N];
        impulse[N - 1] = 1.;
        let zero = [0.; N];
        let mut left = [0.; N];
        let mut right = [0.; N];
        for decoder in [DecoderMode::MagLsPc, DecoderMode::BiMagLs] {
            let mut cfg = BinauralConfig {
                block_frames: N,
                equal_loudness_match: false,
                ..Default::default()
            };
            cfg.hybrid.externalization = 0.;
            cfg.hybrid.decoder = decoder;
            let mut engine = BinauralEngine::new(cfg.clone(), Arc::default()).unwrap();
            engine.prepare_hoa_input().unwrap();
            let mut worst = 0_f64;
            for order in [3, 4] {
                cfg.hybrid.hoa_order = order;
                assert!(engine.update(&cfg));
                let target = engine.head.profile.as_deref().unwrap() as &dyn HrtfProvider;
                let bank = solver::prepare(order, PREPARED_RADIUS, Some(target), false).unwrap();
                for (acn, taps) in bank.iter().enumerate() {
                    engine.reset();
                    assert!(engine.tail_frames() >= taps.len() - 1);
                    let mut channels = [&zero[..]; 25];
                    channels[acn] = &impulse;
                    let gain = if acn.is_multiple_of(2) { -0.75 } else { 0.5 };
                    let field = HoaSceneSlice {
                        order,
                        gain,
                        channels: &channels[..bank.len()],
                    };
                    assert!(taps.iter().flatten().any(|x| x.abs() > 1e-7));
                    for block in 0..=taps.len().div_ceil(N) + 1 {
                        if block == 0 {
                            engine
                                .process_block_with_hoa(&empty, &[field], &mut left, &mut right)
                                .unwrap();
                        } else {
                            engine.process_block(&empty, &mut left, &mut right).unwrap();
                        }
                        for (i, (&l, &r)) in left.iter().zip(&right).enumerate() {
                            let reference = (block * N + i)
                                .checked_sub(N - 1)
                                .and_then(|t| taps.get(t))
                                .copied()
                                .unwrap_or_default();
                            for (raw, expected) in [l, r].into_iter().zip(reference) {
                                let err =
                                    (f64::from(raw) - f64::from(gain) * f64::from(expected)).abs();
                                assert!(
                                    err < 3.162_277_660_168_379e-6,
                                    "{decoder:?} {order}OA ACN {acn} block {block} i={i} err={err:e}"
                                );
                                worst = worst.max(err);
                            }
                        }
                    }
                }
            }
            eprintln!("{decoder:?}, H7 41 native ACNs, largest time-domain residual {worst:e}");
        }
    }
}
