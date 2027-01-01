//! Control-thread SOFA import. Free-field HRIRs and measured rooms are
//! separate types: a room is never converted into a minimum-phase HRTF.
//! Runtime lookup reads only the prepared mesh and kernels.
mod container;
mod geometry;
mod resample;
#[cfg(test)]
mod tests;

pub use crate::dtf::{CommonTransferFunction, CtfConditioning};
pub use crate::hrtf::Kernel;
pub use crate::upsample::Refinement;
use crate::{
    BinauralError, HrtfProvider, SAMPLE_RATE_HZ, direct_path::MAX_ITD, hrtf::TAPS, mesh::Mesh,
    profile_file::ProfileKind,
};
use container::{Asset, Kind};

type Result<T> = std::result::Result<T, BinauralError>;

/// WAV room responses share the SOFA Data.IR converter and its cached
/// plans. The caller limits the aggregate number of samples before allocation.
#[derive(Default)]
pub(crate) struct RoomResampler(resample::Converter);

impl RoomResampler {
    pub(crate) fn convert(&mut self, ir: &[f32], rate: u32, out: &mut [f32]) -> Result<()> {
        self.0.convert(ir, rate, out)
    }
}

fn invalid(reason: impl std::fmt::Display) -> BinauralError {
    BinauralError::SofaLoadFailed(reason.to_string())
}

#[derive(Clone, Debug)]
pub struct Metadata {
    pub convention: String,
    pub version: String,
    pub convention_version: String,
    pub room_type: String,
    /// Axis names in the file, before conversion to M × R × E × N.
    pub ir_axes: &'static str,
    pub delay_axes: &'static str,
    pub emitters: usize,
    pub input_frames: usize,
    /// Common advance of the recording time origin in 48 kHz samples.
    /// Subtract this from a room delay to recover the signed file delay.
    pub delay_origin_shift_samples: f64,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Provenance {
    pub title: Option<String>,
    pub database_name: Option<String>,
    pub listener_short_name: Option<String>,
    pub listener_description: Option<String>,
    pub receiver_description: Option<String>,
    pub room_description: Option<String>,
    pub license: Option<String>,
    pub origin: Option<String>,
    pub author_contact: Option<String>,
    pub comment: Option<String>,
    pub data_ir_units: Option<String>,
}

/// Declared compensation state for a directional HRIR asset.  The renderer
/// always prepares a DTF from the source IR on the control thread, so an asset
/// that explicitly contains DFEQ or headphone EQ must be rejected by callers
/// before another equalizer is attached.  Unknown metadata remains loadable
/// for compatibility and is surfaced for an explicit control-plane decision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HrirCompensation {
    #[default]
    Unknown,
    /// Raw or explicitly uncompensated source responses.
    Uncompensated,
    /// Diffuse-field equalization is already present in the source data.
    DiffuseField,
    /// Free-field equalization is already present in the source data.
    FreeField,
    /// A headphone transfer function has already been applied.
    HeadphoneEq,
}

impl HrirCompensation {
    pub fn already_equalized(self) -> bool {
        matches!(
            self,
            Self::DiffuseField | Self::FreeField | Self::HeadphoneEq
        )
    }

    /// Whether applying the renderer's DFEQ is explicitly safe.
    pub fn permits_dfeq(self) -> bool {
        matches!(self, Self::Uncompensated)
    }

    pub fn from_provenance(provenance: &Provenance) -> Self {
        let text = [
            provenance.title.as_deref(),
            provenance.database_name.as_deref(),
            provenance.listener_short_name.as_deref(),
            provenance.listener_description.as_deref(),
            provenance.receiver_description.as_deref(),
            provenance.room_description.as_deref(),
            provenance.origin.as_deref(),
            provenance.comment.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("; ")
        .to_ascii_lowercase();
        let has = |phrases: &[&str]| phrases.iter().any(|phrase| text.contains(phrase));
        // Negated phrases are checked first so e.g. "no headphone EQ" does
        // not become a false positive for an already equalized asset.
        let no_headphone_eq = has(&[
            "no headphone eq",
            "no headphone compensation",
            "without headphone eq",
            "without hptf",
            "uncompensated headphone",
        ]);
        if !no_headphone_eq
            && has(&[
                "headphone eq",
                "headphone compensation",
                "headphone compensated",
                "headphone equalized",
                "hptf",
                "impulcifer",
                "hesuvi",
            ])
        {
            return Self::HeadphoneEq;
        }
        if has(&[
            "diffuse field compensation",
            "diffuse-field compensation",
            "diffuse field compensated",
            "diffuse-field compensated",
            "dfeq",
        ]) {
            return Self::DiffuseField;
        }
        if has(&[
            "free field compensation",
            "free-field compensation",
            "free field compensated",
            "free-field compensated",
        ]) {
            return Self::FreeField;
        }
        // A negated headphone-EQ phrase only rules out that one category. It
        // does not prove that the HRIR is raw, so leave otherwise unspecified
        // provenance conservative and let the caller request an explicit
        // control-plane decision.
        if has(&[
            "raw",
            "uncompensated",
            "no compensation",
            "compensation: none",
        ]) {
            return Self::Uncompensated;
        }
        Self::Unknown
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub position_m: [f32; 3],
    pub view: [f32; 3],
    pub up: [f32; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct Measurement {
    pub listener: Pose,
    pub source: Pose,
    /// Local positions in canonical left, right order.
    pub receiver_positions_m: [[f32; 3]; 2],
    /// True when Data.IR and Data.Delay had to exchange receiver indices.
    pub reversed_ears: bool,
    /// The historical ARI export wrote the opposite receiver labels while
    /// keeping the actual left and right responses in normal order.
    pub corrected_ari_positions: bool,
    /// Original recording rate. Playback responses and delays use 48 kHz.
    pub sample_rate_hz: u32,
    /// Number of frames after sample-rate conversion, excluding any padding.
    pub frames: usize,
}

/// A borrowed room IR. Apply delay_samples once in addition to the samples.
pub struct RoomResponse<'a> {
    pub samples: &'a [f32],
    pub delay_samples: f64,
}

/// Raw binaural room measurements for offline inspection and room preparation.
/// No diffuse-field equalization, normalization, delay folding or decay trimming.
pub struct RoomProfile(Asset);

impl RoomProfile {
    pub fn load(path: &str) -> Result<Self> {
        Self::from_bytes(ProfileKind::Sofa.read(path).map_err(invalid)?)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        container::read(bytes, Kind::Room).map(Self)
    }

    pub fn metadata(&self) -> &Metadata {
        &self.0.metadata
    }

    pub fn measurements(&self) -> &[Measurement] {
        &self.0.measurements
    }

    /// Head-relative emitter [front, left, up] in metres, including both poses.
    pub fn emitter_relative_m(&self, measurement: usize, emitter: usize) -> Option<[f32; 3]> {
        let e = self.0.metadata.emitters;
        if measurement >= self.0.measurements.len() || emitter >= e {
            return None;
        }
        Some(self.0.relative_m[measurement * e + emitter])
    }

    /// Zero-based indices. Ear 0 is left and ear 1 is right in every measurement.
    pub fn response(
        &self,
        measurement: usize,
        ear: usize,
        emitter: usize,
    ) -> Option<RoomResponse<'_>> {
        let position = self.0.measurements.get(measurement)?;
        let e = self.0.metadata.emitters;
        if ear >= 2 || emitter >= e {
            return None;
        }
        let index = (measurement * 2 + ear) * e + emitter;
        let first = index * self.0.taps;
        Some(RoomResponse {
            samples: &self.0.ir[first..first + position.frames],
            delay_samples: self.0.delays[index],
        })
    }
}

pub struct Profile {
    metadata: Metadata,
    measurements: Vec<Measurement>,
    measured_radius: Option<f32>,
    measured_areas: Vec<f32>,
    directions: Vec<[f32; 3]>,
    mesh: Mesh,
    kernels: Vec<Kernel>,
    // Includes the interaural group delay of the two minimum-phase FIRs.
    // Keep this compact for the bilateral path, which only needs delays.
    total_itd: Vec<f32>,
    common_transfer_function: CommonTransferFunction,
    measured_distances_m: Vec<f32>,
    measured_count: usize,
    refinement: Refinement,
}

const NOMINAL_RADIUS: f32 = 0.0875;

pub(crate) struct RawHrir {
    pub directions: Vec<[f32; 3]>,
    pub ir: Vec<f32>,
    pub taps: usize,
    pub delays: Vec<[f32; 2]>,
    pub radius: f32,
    measured_radius: Option<f32>,
    distances: Vec<f32>,
    metadata: Metadata,
    measurements: Vec<Measurement>,
}

fn length([x, y, z]: [f32; 3]) -> f32 {
    x.hypot(y).hypot(z)
}

fn normalize_direction(point: [f32; 3], index: usize) -> Result<([f32; 3], f32)> {
    let radius = length(point);
    if !radius.is_finite() || radius <= 1e-6 {
        return Err(invalid(format!(
            "Invalid HRIR direction at index {index}: non-finite or zero radius"
        )));
    }
    Ok((point.map(|x| x / radius), radius))
}

fn measured_radius(rows: &[Measurement]) -> Option<f32> {
    // Some files (e.g. HUTUBS pp2) report ±0.75 m. These positions
    // unambiguously specify ear order, but would attenuate every ITD by
    // nearly 90%. Do not guess a unit correction or infer size from ITD.
    let [left, right] = rows.first()?.receiver_positions_m;
    let radius = 0.5 * length(std::array::from_fn(|i| left[i] - right[i]));
    if !(0.070..=0.110).contains(&radius) {
        return None;
    }
    rows.iter()
        .all(|row| {
            let [l, r] = row.receiver_positions_m;
            (0.5 * length(std::array::from_fn(|i| l[i] - r[i])) - radius).abs() <= 0.001
        })
        .then_some(radius)
}

pub(crate) fn raw_hrir(bytes: Vec<u8>) -> Result<RawHrir> {
    let asset = container::read(bytes, Kind::Hrir)?;
    let mut directions = asset.relative_m;
    let mut distances = Vec::with_capacity(directions.len());
    for (index, p) in directions.iter_mut().enumerate() {
        let (unit, radius) = normalize_direction(*p, index)?;
        distances.push(radius);
        *p = unit;
    }
    let measured_radius = measured_radius(&asset.measurements);
    // The direct path retains the interaural difference. Remove each
    // common offset before f32 rounding so long origins keep sub-sample ITD.
    let delays = asset
        .delays
        .chunks_exact(2)
        .map(|d| {
            let first = d[0].min(d[1]);
            [(d[0] - first) as f32, (d[1] - first) as f32]
        })
        .collect();
    Ok(RawHrir {
        metadata: asset.metadata,
        measurements: asset.measurements,
        radius: measured_radius.unwrap_or(NOMINAL_RADIUS),
        measured_radius,
        directions,
        distances,
        ir: asset.ir,
        taps: asset.taps,
        delays,
    })
}

impl Profile {
    pub fn load(path: &str) -> Result<Self> {
        Self::from_bytes(ProfileKind::Sofa.read(path).map_err(invalid)?)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let RawHrir {
            mut directions,
            distances,
            ir,
            taps,
            delays,
            radius,
            measured_radius,
            metadata,
            measurements,
        } = raw_hrir(bytes)?;
        let (mut mesh, mut builder) = Mesh::build_with_builder(&directions)?;
        if mesh
            .duplicates()
            .iter()
            .any(|&(i, j)| (distances[i] - distances[j]).abs() > 0.001)
        {
            return Err(invalid(
                "SourcePosition has multiple distances for a single HRIR direction",
            ));
        }
        let measured_areas = mesh.areas().to_vec();
        let (mut kernels, mut total_itd, common_transfer_function) =
            crate::dtf::prepare(&directions, &measured_areas, &ir, taps, &delays)?;
        drop(ir);
        let measured = directions.len();
        let refinement =
            crate::upsample::refine(&mut directions, &mut kernels, &mut total_itd, &mesh, radius)?;
        if directions.len() != kernels.len() || directions.len() != total_itd.len() {
            return Err(invalid("Inconsistent DTF grid"));
        }
        // ITD = pure delay + intrinsic FIR lag. Only the pure delay is
        // adjustable at run time, but the requested scale applies to both.
        for (k, total) in kernels.iter().zip(&mut total_itd) {
            *total += k.itd;
            if !total.is_finite()
                || total.abs() > 64.001
                || !k.ears.iter().flatten().all(|x| x.is_finite())
                || [0.070, 0.110]
                    .into_iter()
                    .any(|target| (k.itd + *total * (target / radius - 1.)).abs() > MAX_ITD)
            {
                return Err(invalid(
                    "Invalid DTF or ITD exceeds the supported head-radius range",
                ));
            }
        }
        if directions.len() > measured {
            mesh = builder.extend(&directions[measured..])?;
        }
        Ok(Self {
            metadata,
            measurements,
            measured_radius,
            measured_areas,
            directions,
            mesh,
            kernels,
            total_itd,
            common_transfer_function,
            measured_distances_m: distances,
            measured_count: measured,
            refinement,
        })
    }

    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }
    pub fn measurements(&self) -> &[Measurement] {
        &self.measurements
    }
    pub fn refinement(&self) -> Refinement {
        self.refinement
    }

    /// Measured anchors first in original row order, then refinement points.
    pub fn directions(&self) -> &[[f32; 3]] {
        &self.directions
    }
    /// Steradians on the final interpolation grid.
    pub fn areas(&self) -> &[f32] {
        self.mesh.areas()
    }
    /// Original Voronoi quadrature used to compute the common transfer function.
    pub fn measured_areas(&self) -> &[f32] {
        &self.measured_areas
    }
    /// None if the declared separation is implausible for a single human head.
    pub fn measured_radius_m(&self) -> Option<f32> {
        self.measured_radius
    }
    pub fn reference_radius_m(&self) -> f32 {
        self.measured_radius.unwrap_or(NOMINAL_RADIUS)
    }

    pub fn common_transfer_function(&self) -> &CommonTransferFunction {
        &self.common_transfer_function
    }

    /// Declared source compensation, retained separately from the prepared
    /// kernels so callers can enforce the single-DFEQ rule before playback.
    pub fn hrir_compensation(&self) -> HrirCompensation {
        HrirCompensation::from_provenance(&self.metadata.provenance)
    }

    pub fn measured_distances_m(&self) -> &[f32] {
        &self.measured_distances_m
    }

    pub fn measured_kernels(&self) -> &[Kernel] {
        &self.kernels[..self.measured_count]
    }

    pub fn measured_total_itd(&self) -> &[f32] {
        &self.total_itd[..self.measured_count]
    }

    pub(crate) fn weights(&self, az: f32, el: f32) -> [(usize, f32); 3] {
        let (s, c) = az.sin_cos();
        let (z, r) = el.sin_cos();
        self.mesh.weights([c * r, s * r, z])
    }

    /// Total right-minus-left ITD at the requested radius, in samples.
    /// The bilateral encoder uses its slope while the filters stay fixed.
    pub(crate) fn weighted_delay(&self, weights: [(usize, f32); 3], radius: f32) -> f32 {
        let total = weights
            .into_iter()
            .map(|(i, w)| w * self.total_itd[i])
            .sum::<f32>();
        total * (radius / self.reference_radius_m())
    }

    /// The DTF contributes an immutable part of the delay. Adding the
    /// change in *total* ITD here prevents scaling that part a second time.
    pub(crate) fn residual(&self, weights: [(usize, f32); 3], radius: f32) -> f32 {
        let factor = radius / self.reference_radius_m() - 1.;
        weights
            .into_iter()
            .map(|(i, w)| w * (self.kernels[i].itd + factor * self.total_itd[i]))
            .sum()
    }

    /// Delay-line contribution only, in samples. Does not interpolate FIRs.
    pub(crate) fn delay(&self, az: f32, el: f32, radius: f32) -> f32 {
        self.residual(self.weights(az, el), radius)
    }

    pub(crate) fn kernel(&self, az: f32, el: f32, radius: f32) -> Kernel {
        let mut h = Kernel::default();
        self.kernel_into(az, el, radius, &mut h);
        h
    }

    pub(crate) fn kernel_into(&self, az: f32, el: f32, radius: f32, h: &mut Kernel) {
        let weights = self.weights(az, el);
        h.itd = self.residual(weights, radius);
        h.ears = [[0.; TAPS]; 2];
        for (i, w) in weights {
            if w == 0. {
                continue;
            }
            let k = &self.kernels[i];
            for (out, ear) in h.ears.iter_mut().zip(&k.ears) {
                for (x, &y) in out.iter_mut().zip(ear) {
                    *x += w * y;
                }
            }
        }
    }
}

impl HrtfProvider for Profile {
    fn sample_rate(&self) -> u32 {
        SAMPLE_RATE_HZ
    }

    fn min_phase_taps(&self) -> usize {
        TAPS
    }

    fn magls_decoder_matrix(&self, _: u8) -> Option<&[f32]> {
        // SOFA supplies no precomputed decoder. The control-thread solver
        // constructs one for each order, head size and selected encoding.
        None
    }

    fn lookup_dtf_min_phase(
        &self,
        az: f32,
        el: f32,
        radius: f32,
        l: &mut [f32],
        r: &mut [f32],
    ) -> f32 {
        if !az.is_finite() || !el.is_finite() || !(0.070..=0.110).contains(&radius) {
            l.fill(0.);
            r.fill(0.);
            return 0.;
        }
        if l.is_empty() && r.is_empty() {
            return self.delay(az, el, radius) / SAMPLE_RATE_HZ as f32;
        }
        let h = self.kernel(az, el, radius);
        for (out, ear) in [l, r].into_iter().zip(&h.ears) {
            let n = out.len().min(TAPS);
            out[..n].copy_from_slice(&ear[..n]);
            out[n..].fill(0.);
        }
        h.itd / SAMPLE_RATE_HZ as f32
    }

    fn lookup_itd_seconds(&self, az: f32, el: f32, radius: f32) -> f32 {
        if !az.is_finite() || !el.is_finite() || !(0.070..=0.110).contains(&radius) {
            return 0.;
        }
        self.delay(az, el, radius) / SAMPLE_RATE_HZ as f32
    }
}
