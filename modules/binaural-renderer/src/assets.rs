//! Immutable preparation shared by sessions using the same built-in head.
//! No cache access occurs in process_block, including during an order change.
use crate::{
    BinauralError, DecoderMode, HrtfProvider, HybridSpatialConfig,
    correction::{self, Correction},
    glide::Model,
    hoa_bus::{Cues, HoaBus, OrderPair, PREPARED_RADIUS},
    profile_file::ProfileKind,
    shared_correction::{self, MagCorrection},
    sofa::Profile,
    sofa_library::sha256,
    solver,
};
use std::sync::{Arc, OnceLock};

// University of York, SADIE II v2-2, Apache-2.0. See data/NOTICE-SADIE.md.
// One address for both import comparison and built-in decoding. A const
// can embed a second 11.1 MiB copy in a different codegen unit.
static H7: &[u8] = include_bytes!("../data/sadie-h7.sofa");
type FilterSet = Result<Filters, BinauralError>;

// The native sound field and a single-bus point-source session use the
// same six ACN matrices. The extra steering modes only belong to point
// sources. Cache the matrices independently, scoped to one opened head.
#[derive(Default)]
struct MagBanks(OnceLock<Result<Arc<[OrderPair]>, BinauralError>>);

impl MagBanks {
    fn get(&self, profile: Option<&Profile>) -> Result<Arc<[OrderPair]>, BinauralError> {
        self.0
            .get_or_init(|| Head::solve_banks(profile, false))
            .clone()
    }
}

pub(crate) struct SpatialHead {
    pub profile: Option<Arc<Profile>>,
    pub reference_gain: [f32; 2],
    pub glider: Option<Arc<Model>>,
    mag_banks: Arc<MagBanks>,
    // Only a cache discriminator for the render-state handoff. Each load
    // still performs the complete file and profile checks independently.
    // Content identity, rather than a pathname or process-random hash.  This
    // discriminator is used only while handing a prepared control-state to a
    // new session.  It does not make personal SOFA data globally cached.
    file_key: Option<[u8; 32]>,
}

impl SpatialHead {
    /// Return the radius used by the near-field model.
    ///
    /// The UI default is the renderer's nominal 87.5 mm radius. When that
    /// default is still active, a measured SOFA receiver separation is a more
    /// accurate physical width for DVF. Any other value is an explicit user
    /// override and remains authoritative, including for SOFAs whose receiver
    /// positions are missing or implausible.
    pub(crate) fn dvf_radius_m(&self, configured: f32) -> f32 {
        if (configured - PREPARED_RADIUS).abs() <= 1e-6 {
            self.profile
                .as_deref()
                .and_then(Profile::measured_radius_m)
                .unwrap_or(configured)
        } else {
            configured
        }
    }

    pub(super) fn same_source(&self, other: &Self) -> bool {
        match (&self.profile, &other.profile) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                Arc::ptr_eq(a, b) || (self.file_key.is_some() && self.file_key == other.file_key)
            }
            _ => false,
        }
    }

    pub fn cues(&self, az: f32, el: f32, side: f32) -> Cues {
        if let Some(p) = &self.profile {
            let weights = p.weights(az, el);
            let itd = p.weighted_delay(weights, PREPARED_RADIUS);
            let propagation = p.residual(weights, PREPARED_RADIUS);
            ([itd, propagation], weights, [az, el]).into()
        } else {
            let itd = 3. * PREPARED_RADIUS * crate::SAMPLE_RATE_HZ as f32 / 343. * side;
            [itd, 0.].into()
        }
    }
}

struct Filters {
    banks: Arc<[OrderPair]>,
    glider: Option<Arc<Model>>,
    corrections: Option<Arc<[Correction; 2]>>,
    mag_corrections: Option<Arc<[MagCorrection; 2]>>,
    reference_gain: [f32; 2],
}

impl Filters {
    fn bus(&self, frames: usize, order: u8, mode: DecoderMode) -> Result<HoaBus, BinauralError> {
        if let Some(corrections) = &self.corrections {
            HoaBus::with_corrections(frames, order, mode, &self.banks, Some(corrections.clone()))
        } else if let Some(models) = &self.mag_corrections {
            HoaBus::with_mag_corrections(frames, order, &self.banks, models.clone())
        } else {
            HoaBus::new(frames, order, mode, &self.banks)
        }
    }
}

struct Head {
    profile: Option<Arc<Profile>>,
    mag_banks: Arc<MagBanks>,
    single: OnceLock<FilterSet>,
    bilateral: OnceLock<FilterSet>,
}

static ANALYTIC: OnceLock<Head> = OnceLock::new();
static MEASURED: OnceLock<Result<Head, BinauralError>> = OnceLock::new();

impl Head {
    fn new(profile: Option<Profile>) -> Self {
        Self {
            profile: profile.map(Arc::new),
            mag_banks: Arc::default(),
            single: OnceLock::new(),
            bilateral: OnceLock::new(),
        }
    }

    fn builtin() -> Result<&'static Head, BinauralError> {
        MEASURED
            .get_or_init(|| Profile::from_bytes(H7.to_vec()).map(|p| Self::new(Some(p))))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn solve_banks(
        profile: Option<&Profile>,
        bilateral: bool,
    ) -> Result<Arc<[OrderPair]>, BinauralError> {
        let profile = profile.map(|p| p as &dyn HrtfProvider);
        let radii: &[f32] = if bilateral {
            &[PREPARED_RADIUS]
        } else {
            &[0.070, PREPARED_RADIUS, 0.110]
        };
        let mut banks = radii
            .iter()
            .map(|&radius| {
                Ok::<_, BinauralError>([
                    solver::prepare(3, radius, profile, bilateral)?,
                    solver::prepare(4, radius, profile, bilateral)?,
                ])
            })
            .collect::<Result<Vec<_>, _>>()?;
        if !bilateral {
            // Independent MagLS phase choices are not safe to interpolate
            // between head sizes. Register neighbouring banks before use.
            solver::align_radii(&mut banks)?;
        }
        Ok(banks.into())
    }

    fn solve(&self, bilateral: bool) -> FilterSet {
        let banks = if bilateral {
            Self::solve_banks(self.profile.as_deref(), true)?
        } else {
            self.mag_banks.get(self.profile.as_deref())?
        };
        let corrections = if let Some(p) = self.profile.as_deref().filter(|_| bilateral) {
            Some(Arc::new([
                correction::prepare(p, &banks[0][0])?,
                correction::prepare(p, &banks[0][1])?,
            ]))
        } else {
            None
        };
        let mag_corrections = if let Some(p) = self.profile.as_deref().filter(|_| !bilateral) {
            Some(Arc::new(shared_correction::prepare(p, &banks)?))
        } else {
            None
        };
        let glider = match (&mag_corrections, &corrections) {
            (Some(m), _) => Some(Arc::new(Model::single(banks.clone(), m.clone()))),
            (_, Some(b)) => Some(Arc::new(Model::bilateral(banks.clone(), b.clone()))),
            _ => None,
        };
        let mut filters = Filters {
            glider,
            banks,
            corrections,
            mag_corrections,
            reference_gain: [1.; 2],
        };
        let mode = if bilateral {
            DecoderMode::BiMagLs
        } else {
            DecoderMode::MagLsPc
        };
        let head = SpatialHead {
            profile: self.profile.clone(),
            mag_banks: self.mag_banks.clone(),
            file_key: None,
            reference_gain: [1.; 2],
            glider: None,
        };
        for (index, order) in [3, 4].into_iter().enumerate() {
            let mut bus = filters.bus(crate::calibration::N, order, mode)?;
            filters.reference_gain[index] =
                crate::calibration::matched_gain(&head, &mut bus, order)?;
        }
        Ok(filters)
    }

    fn instantiate(
        &self,
        cfg: &HybridSpatialConfig,
        frames: usize,
    ) -> Result<(SpatialHead, HoaBus), BinauralError> {
        let cache = match cfg.decoder {
            DecoderMode::MagLsPc => &self.single,
            DecoderMode::BiMagLs => &self.bilateral,
        };
        let filters = cache
            .get_or_init(|| self.solve(cfg.decoder == DecoderMode::BiMagLs))
            .as_ref()
            .map_err(Clone::clone)?;
        let bus = filters.bus(frames, cfg.hoa_order, cfg.decoder)?;
        let head = SpatialHead {
            profile: self.profile.clone(),
            mag_banks: self.mag_banks.clone(),
            file_key: None,
            reference_gain: filters.reference_gain,
            glider: filters.glider.clone(),
        };
        Ok((head, bus))
    }
}

/// Use the exact head already opened for direct objects. No second pathname
/// lookup, global personal-profile cache, or per-source LF steering.
pub(super) fn native_bus(
    head: &SpatialHead,
    frames: usize,
    order: u8,
) -> Result<HoaBus, BinauralError> {
    let banks = head.mag_banks.get(head.profile.as_deref())?;
    HoaBus::new(frames, order, DecoderMode::MagLsPc, &banks)
}

pub(crate) fn prepare(
    cfg: &HybridSpatialConfig,
    frames: usize,
) -> Result<(SpatialHead, HoaBus), BinauralError> {
    if let Some(path) = cfg.sofa_path.as_deref() {
        // A pathname is not an identity. Always validate and read the actual
        // file. Never retain personal measurements in the global cache.
        let bytes = ProfileKind::Sofa
            .read(path)
            .map_err(|e| BinauralError::SofaLoadFailed(format!("SOFA read: {e}")))?;
        if bytes.as_slice() != H7 {
            let key = sha256(&bytes);
            let head = Head::new(Some(Profile::from_bytes(bytes)?));
            let (mut spatial, bus) = head.instantiate(cfg, frames)?;
            spatial.file_key = Some(key);
            return Ok((spatial, bus));
        }
    } else if cfg.reference {
        return ANALYTIC
            .get_or_init(|| Head::new(None))
            .instantiate(cfg, frames);
    }
    Head::builtin()?.instantiate(cfg, frames)
}

#[cfg(test)]
#[path = "../tests/support/phase1_h7_columns.rs"]
mod phase1_h7_columns;

#[cfg(test)]
mod native_tests {
    use super::*;

    #[test]
    fn dvf_uses_measured_sofa_width_at_the_nominal_radius() {
        let measured = Profile::from_bytes(H7.to_vec()).unwrap();
        assert!(
            (measured.measured_radius_m().unwrap() - 0.09).abs() < 1e-6,
            "unexpected H7 receiver separation"
        );
        let head = SpatialHead {
            profile: Some(Arc::new(measured)),
            reference_gain: [1.; 2],
            glider: None,
            mag_banks: Arc::default(),
            file_key: None,
        };
        assert!((head.dvf_radius_m(PREPARED_RADIUS) - 0.09).abs() < 1e-6);
        // A non-nominal value is an explicit user override.
        assert_eq!(head.dvf_radius_m(0.1), 0.1);
        let analytic = SpatialHead {
            profile: None,
            reference_gain: [1.; 2],
            glider: None,
            mag_banks: Arc::default(),
            file_key: None,
        };
        assert_eq!(analytic.dvf_radius_m(PREPARED_RADIUS), PREPARED_RADIUS);
    }

    #[test]
    fn native_matrices_are_shared_by_head_but_private_profiles_are_not_global() {
        let profile =
            || Profile::from_bytes(include_bytes!("../tests/data/phase0.sofa").to_vec()).unwrap();
        let h = Head::new(Some(profile()));
        let mut cfg = crate::BinauralConfig::default().hybrid;
        cfg.decoder = DecoderMode::BiMagLs;
        let (native, _) = h.instantiate(&cfg, 127).unwrap();
        // Merely opening a bilateral session must not solve the single bus.
        assert!(h.mag_banks.0.get().is_none());
        native_bus(&native, 127, 3).unwrap();
        let banks = h.mag_banks.0.get().unwrap().as_ref().unwrap();
        cfg.decoder = DecoderMode::MagLsPc;
        let _single = h.instantiate(&cfg, 127).unwrap();
        let filters = h.single.get().unwrap().as_ref().unwrap();
        assert!(Arc::ptr_eq(&filters.banks, banks));
        let independent = Head::new(Some(profile()));
        assert!(independent.mag_banks.0.get().is_none());
        let other = independent
            .mag_banks
            .get(independent.profile.as_deref())
            .unwrap();
        assert!(!Arc::ptr_eq(&other, banks));
    }
}
