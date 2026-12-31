//! Canonical SOFA library inspection and deterministic candidate clustering.
//! This module intentionally has no serialization dependency.  The CLI consumes
//! the public records below and emits its frozen JSONL representation.
#![allow(clippy::needless_range_loop)]

use crate::{
    profile_file::ProfileKind,
    sofa::{self, HrirCompensation, Profile, Provenance, RoomProfile},
};
use std::{
    cmp::Ordering,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering as AtomicOrdering},
    },
    thread,
};

pub const INDEX_VERSION: u32 = 1;
const ERB_BANDS: usize = 28;
const ERB_LOW: f64 = 700.0;
const ERB_HIGH: f64 = 18_000.0;
const SAMPLE_RATE: f64 = 48_000.0;
const MATCH_TOLERANCE_DEG: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SofaRole {
    HumanHrtf,
    ArtificialHead5128,
    Room,
    Rejected,
}
impl SofaRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HumanHrtf => "human_hrtf",
            Self::ArtificialHead5128 => "artificial_head_5128",
            Self::Room => "room_brir",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SubjectKind {
    Human,
    Reference5128,
    ArtificialHead,
    Simulation,
    Room,
    Unknown,
}
impl SubjectKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "Human",
            Self::Reference5128 => "Reference5128",
            Self::ArtificialHead => "ArtificialHead",
            Self::Simulation => "Simulation",
            Self::Room => "Room",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverageMetrics {
    pub horizontal_ring_only: bool,
    pub eligible_elevation: bool,
    pub largest_gap_deg: u32,
    pub measured_directions: usize,
    pub sample_rates_hz: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HrtfFeatures {
    pub values: [f32; 58],
    pub direction_features: Vec<DirectionalFeatures>,
    pub weights: Vec<f32>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct DirectionalFeatures {
    pub direction: [f32; 3],
    pub itd_us: f32,
    pub ild_db: f32,
    pub left_erb_db: [f32; ERB_BANDS],
    pub right_erb_db: [f32; ERB_BANDS],
}

#[derive(Clone, Debug)]
pub struct SofaLibraryEntry {
    pub path: String,
    pub content_sha256: [u8; 32],
    pub sha256_hex: String,
    pub accepted: bool,
    pub effective_role: SofaRole,
    pub subject_kind: SubjectKind,
    pub subject_id: String,
    pub provenance: Provenance,
    pub coverage: CoverageMetrics,
    pub measured_distances_m: Vec<f32>,
    pub features: Option<HrtfFeatures>,
    pub brir_compensation: Option<String>,
    pub reason: Option<String>,
}
impl SofaLibraryEntry {
    pub fn accepted(&self) -> bool {
        self.effective_role != SofaRole::Rejected
    }

    /// Derive the HRIR compensation state from the retained SOFA provenance.
    /// The state is intentionally computed on inspection/control paths and is
    /// never copied into a render-time asset.
    pub fn hrir_compensation(&self) -> HrirCompensation {
        HrirCompensation::from_provenance(&self.provenance)
    }
}

#[derive(Clone, Debug)]
pub enum ClusterPlan {
    Clustered { candidates: Vec<ClusterCandidate> },
    Bypassed { reason: String },
}
#[derive(Clone, Debug)]
pub struct ClusterCandidate {
    pub entry: SofaLibraryEntry,
    pub cluster_id: usize,
    pub eligible_elevation: bool,
    pub horizontal_ring_only: bool,
}

#[derive(Clone, Debug, Default)]
pub struct InspectionSummary {
    pub scanned: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub duplicates: usize,
}

#[derive(Clone, Debug)]
pub struct ValidationReport {
    pub ok: bool,
    pub checks: Vec<ValidationCheck>,
}
#[derive(Clone, Debug)]
pub struct ValidationCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// Pure Rust FIPS 180-4 SHA-256.  The implementation is deliberately local so
/// the inspection binary remains dependency-free and reproducible.
pub fn sha256(content: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (content.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity((content.len() + 72) & !63);
    msg.extend_from_slice(content);
    msg.push(0x80);
    while !(msg.len() + 8).is_multiple_of(64) {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for schedule_index in 16..64 {
            let sigma0 = w[schedule_index - 15].rotate_right(7)
                ^ w[schedule_index - 15].rotate_right(18)
                ^ (w[schedule_index - 15] >> 3);
            let sigma1 = w[schedule_index - 2].rotate_right(17)
                ^ w[schedule_index - 2].rotate_right(19)
                ^ (w[schedule_index - 2] >> 10);
            w[schedule_index] = w[schedule_index - 16]
                .wrapping_add(sigma0)
                .wrapping_add(w[schedule_index - 7])
                .wrapping_add(sigma1);
        }
        let (
            mut state_a,
            mut state_b,
            mut state_c,
            mut state_d,
            mut state_e,
            mut state_f,
            mut state_g,
            mut state_h,
        ) = (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = state_e.rotate_right(6) ^ state_e.rotate_right(11) ^ state_e.rotate_right(25);
            let ch = (state_e & state_f) ^ ((!state_e) & state_g);
            let t1 = state_h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = state_a.rotate_right(2) ^ state_a.rotate_right(13) ^ state_a.rotate_right(22);
            let maj = (state_a & state_b) ^ (state_a & state_c) ^ (state_b & state_c);
            let t2 = s0.wrapping_add(maj);
            state_h = state_g;
            state_g = state_f;
            state_f = state_e;
            state_e = state_d.wrapping_add(t1);
            state_d = state_c;
            state_c = state_b;
            state_b = state_a;
            state_a = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(
                [
                    state_a, state_b, state_c, state_d, state_e, state_f, state_g, state_h,
                ][i],
            );
        }
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[4 * i..4 * i + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}
fn hex_digest(hash: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in hash {
        s.push(char::from(b"0123456789abcdef"[(b >> 4) as usize]));
        s.push(char::from(b"0123456789abcdef"[(b & 15) as usize]));
    }
    s
}
pub fn sha256_hex(content: &[u8]) -> String {
    hex_digest(&sha256(content))
}

pub fn inspect_file(path: &Path) -> Result<SofaLibraryEntry, String> {
    inspect_file_with_features(path, true)
}
pub fn inspect_file_metadata(path: &Path) -> Result<SofaLibraryEntry, String> {
    inspect_file_with_features(path, false)
}
fn inspect_file_with_features(
    path: &Path,
    compute_auditory_features: bool,
) -> Result<SofaLibraryEntry, String> {
    let bytes = ProfileKind::Sofa
        .read(path.to_str().ok_or("non-utf8 path")?)
        .map_err(|e| e.to_string())?;
    inspect_bytes_inner(
        path.to_string_lossy().into_owned(),
        &bytes,
        compute_auditory_features,
    )
}
pub fn inspect_path(path: &Path) -> Result<SofaLibraryEntry, String> {
    inspect_file(path)
}

/// Inspect a sorted batch of SOFA paths in parallel while preserving exact
/// input ordering for deterministic JSONL emission and deduplication.
pub fn inspect_paths_parallel(
    paths: &[PathBuf],
    compute_auditory_features: bool,
) -> Vec<Result<SofaLibraryEntry, String>> {
    if paths.len() <= 1 {
        return paths
            .iter()
            .map(|path| inspect_file_with_features(path, compute_auditory_features))
            .collect();
    }
    let workers = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 8)
        .min(paths.len());
    if workers <= 1 {
        return paths
            .iter()
            .map(|path| inspect_file_with_features(path, compute_auditory_features))
            .collect();
    }
    let next = AtomicUsize::new(0);
    let mut results: Vec<Option<Result<SofaLibraryEntry, String>>> =
        (0..paths.len()).map(|_| None).collect();
    let shards: Vec<Vec<(usize, Result<SofaLibraryEntry, String>)>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        let idx = next.fetch_add(1, AtomicOrdering::Relaxed);
                        if idx >= paths.len() {
                            break;
                        }
                        local.push((
                            idx,
                            inspect_file_with_features(&paths[idx], compute_auditory_features),
                        ));
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    for shard in shards {
        for (idx, result) in shard {
            results[idx] = Some(result);
        }
    }
    results
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err("SOFA worker panicked".into())))
        .collect()
}

pub fn inspect_bytes(path: String, bytes: &[u8]) -> Result<SofaLibraryEntry, String> {
    inspect_bytes_inner(path, bytes, true)
}

fn inspect_bytes_inner(
    path: String,
    bytes: &[u8],
    compute_auditory_features: bool,
) -> Result<SofaLibraryEntry, String> {
    let digest = sha256(bytes);
    if let Ok(profile) = Profile::from_bytes(bytes.to_vec()) {
        return Ok(entry_from_profile(
            path,
            digest,
            profile,
            compute_auditory_features,
        ));
    }
    if let Ok(room) = RoomProfile::from_bytes(bytes.to_vec()) {
        let p = room.metadata().provenance.clone();
        let prepared = crate::brir_profile::PreparedBrir::from_room(&room, None)
            .map_err(|error| format!("{error:?}"))?;
        let compensation = Some(format!("{:?}", prepared.compensation));
        let coverage = coverage_for_room(&room);
        let subject_id = subject_id(&p, SubjectKind::Room);
        return Ok(SofaLibraryEntry {
            path,
            content_sha256: digest,
            sha256_hex: hex_digest(&digest),
            accepted: true,
            effective_role: SofaRole::Room,
            subject_kind: SubjectKind::Room,
            subject_id,
            provenance: p,
            coverage,
            measured_distances_m: room
                .measurements()
                .iter()
                .map(|m| {
                    m.source
                        .position_m
                        .iter()
                        .map(|x| x * x)
                        .sum::<f32>()
                        .sqrt()
                })
                .collect(),
            features: None,
            brir_compensation: compensation,
            reason: None,
        });
    }
    Err("SOFA is neither a directional HRIR nor SingleRoomMIMOSRIR room".into())
}

fn entry_from_profile(
    path: String,
    digest: [u8; 32],
    profile: Profile,
    compute_auditory_features: bool,
) -> SofaLibraryEntry {
    let p = profile.metadata().provenance.clone();
    let (kind, role) = classify_subject(&p, profile.metadata().room_type.as_str());
    let directions = profile.directions()[..profile.measured_kernels().len()].to_vec();
    let features = compute_auditory_features.then(|| {
        compute_features(
            &directions,
            profile.measured_areas(),
            profile.measured_kernels(),
            profile.measured_total_itd(),
        )
    });
    let mut coverage = coverage_for_directions(&directions, profile.measurements());
    coverage.largest_gap_deg = profile.refinement().largest_cap_rad.to_degrees().ceil() as u32;
    SofaLibraryEntry {
        path,
        content_sha256: digest,
        sha256_hex: hex_digest(&digest),
        accepted: role != SofaRole::Rejected,
        effective_role: role,
        subject_kind: kind,
        subject_id: subject_id(&p, kind),
        provenance: p,
        coverage,
        measured_distances_m: profile.measured_distances_m().to_vec(),
        features,
        brir_compensation: None,
        reason: (role == SofaRole::Rejected)
            .then(|| "unsupported or explicitly room-like HRIR".into()),
    }
}

fn classify_subject(p: &Provenance, room_type: &str) -> (SubjectKind, SofaRole) {
    let text = [
        p.title.as_deref(),
        p.database_name.as_deref(),
        p.listener_short_name.as_deref(),
        p.listener_description.as_deref(),
        p.receiver_description.as_deref(),
        p.comment.as_deref(),
        Some(room_type),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
    .to_ascii_lowercase();
    if text.contains("5128") || text.contains("4620") || text.contains("bk 5128") {
        return (SubjectKind::Reference5128, SofaRole::ArtificialHead5128);
    }
    if text.contains("ku100")
        || text.contains("kemar")
        || text.contains("b&k 4128")
        || text.contains("711")
        || text.contains("artificial")
        || text.contains("dummy head")
    {
        return (SubjectKind::ArtificialHead, SofaRole::ArtificialHead5128);
    }
    if text.contains("simulation") || text.contains("synthetic") {
        return (SubjectKind::Simulation, SofaRole::HumanHrtf);
    }
    if p.listener_short_name.is_some() || p.listener_description.is_some() {
        return (SubjectKind::Human, SofaRole::HumanHrtf);
    }
    (SubjectKind::Unknown, SofaRole::HumanHrtf)
}
fn subject_id(p: &Provenance, kind: SubjectKind) -> String {
    p.listener_short_name
        .clone()
        .or_else(|| p.title.clone())
        .unwrap_or_else(|| kind.as_str().to_ascii_lowercase())
}

fn coverage_for_room(room: &RoomProfile) -> CoverageMetrics {
    let dirs: Vec<[f32; 3]> = room
        .measurements()
        .iter()
        .enumerate()
        .map(|(measurement, m)| {
            let [x, y, z] = room
                .emitter_relative_m(measurement, 0)
                .unwrap_or(m.source.position_m);
            let r = x.hypot(y).hypot(z).max(1e-9);
            [x / r, y / r, z / r]
        })
        .collect();
    coverage_for_directions(&dirs, room.measurements())
}
fn coverage_for_directions(dirs: &[[f32; 3]], rows: &[sofa::Measurement]) -> CoverageMetrics {
    let mut az = Vec::new();
    let mut elevations = Vec::new();
    for d in dirs {
        az.push(d[1].atan2(d[0]).to_degrees());
        elevations.push(d[2].clamp(-1.0, 1.0).asin().to_degrees());
    }
    az.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let mut largest: f32 = 0.;
    if az.len() > 1 {
        for i in 0..az.len() {
            let next = if i + 1 < az.len() {
                az[i + 1]
            } else {
                az[0] + 360.
            };
            largest = largest.max(next - az[i]);
        }
    }
    let horizontal = elevations.iter().all(|x| x.abs() <= 5.);
    let eligible = elevations.iter().any(|x| *x > 20.) && elevations.iter().any(|x| *x < -20.);
    CoverageMetrics {
        horizontal_ring_only: horizontal,
        eligible_elevation: eligible,
        largest_gap_deg: largest.ceil() as u32,
        measured_directions: dirs.len(),
        sample_rates_hz: rows
            .iter()
            .map(|m| m.sample_rate_hz)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect(),
    }
}

struct ErbDftTable {
    cos: [[f64; 128]; ERB_BANDS],
    sin: [[f64; 128]; ERB_BANDS],
}

fn erb_centers() -> [f64; ERB_BANDS] {
    let mut out = [0.; ERB_BANDS];
    let erb_rate = |f: f64| 21.4 * (1.0 + 0.00437 * f).log10();
    let inv_erb = |e: f64| ((10f64.powf(e / 21.4) - 1.0) / 0.00437).max(0.0);
    let lo = erb_rate(ERB_LOW);
    let hi = erb_rate(ERB_HIGH);
    for i in 0..ERB_BANDS {
        out[i] = inv_erb(lo + (hi - lo) * i as f64 / (ERB_BANDS - 1) as f64);
    }
    out
}
fn erb_dft_table() -> &'static ErbDftTable {
    static TABLE: OnceLock<ErbDftTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        let centers = erb_centers();
        let mut cos = [[0.0; 128]; ERB_BANDS];
        let mut sin = [[0.0; 128]; ERB_BANDS];
        for (band_index, &freq) in centers.iter().enumerate() {
            let step = std::f64::consts::TAU * freq / SAMPLE_RATE;
            for sample_index in 0..128 {
                let phase = step * sample_index as f64;
                cos[band_index][sample_index] = phase.cos();
                sin[band_index][sample_index] = phase.sin();
            }
        }
        ErbDftTable { cos, sin }
    })
}

fn erb_response_db(ir: &[f32; 128], table: &ErbDftTable) -> [f32; ERB_BANDS] {
    let mut out = [0.0; ERB_BANDS];
    for band_index in 0..ERB_BANDS {
        let mut real = 0.;
        let mut imaginary = 0.;
        let cos_row = &table.cos[band_index];
        let sin_row = &table.sin[band_index];
        for (sample_index, &sample) in ir.iter().enumerate() {
            real += f64::from(sample) * cos_row[sample_index];
            imaginary -= f64::from(sample) * sin_row[sample_index];
        }
        out[band_index] = (20. * (real.hypot(imaginary).max(1e-12).log10())) as f32;
    }
    out
}

fn broadband_db(erb_db: &[f32; ERB_BANDS]) -> f32 {
    let power = erb_db
        .iter()
        .map(|&db| 10f64.powf(f64::from(db) / 10.0))
        .sum::<f64>()
        / erb_db.len() as f64;
    (10.0 * power.max(1e-12).log10()) as f32
}

fn compute_features(
    dirs: &[[f32; 3]],
    areas: &[f32],
    kernels: &[crate::hrtf::Kernel],
    itds: &[f32],
) -> HrtfFeatures {
    let table = erb_dft_table();
    let mut cells = Vec::with_capacity(kernels.len());
    let mut weights = Vec::with_capacity(kernels.len());
    let sum = areas
        .iter()
        .take(kernels.len())
        .map(|x| f64::from(*x))
        .sum::<f64>()
        .max(1e-12);
    for direction_index in 0..kernels.len() {
        let kernel = &kernels[direction_index];
        let left = erb_response_db(&kernel.ears[0], table);
        let right = erb_response_db(&kernel.ears[1], table);
        let l_broad = broadband_db(&left);
        let r_broad = broadband_db(&right);
        let itd = itds.get(direction_index).copied().unwrap_or(kernel.itd) * 1_000_000.
            / SAMPLE_RATE as f32;
        cells.push(DirectionalFeatures {
            direction: dirs.get(direction_index).copied().unwrap_or([0., 0., 1.]),
            itd_us: itd,
            ild_db: l_broad - r_broad,
            left_erb_db: left,
            right_erb_db: right,
        });
        weights.push((f64::from(*areas.get(direction_index).unwrap_or(&1.)) / sum) as f32);
    }
    let mut values = [0.; 58];
    for (cell, &weight) in cells.iter().zip(&weights) {
        values[0] += weight * cell.itd_us;
        values[1] += weight * cell.ild_db;
        for band_index in 0..ERB_BANDS {
            values[2 + band_index] += weight * cell.left_erb_db[band_index];
            values[30 + band_index] += weight * cell.right_erb_db[band_index];
        }
    }
    HrtfFeatures {
        values,
        direction_features: cells,
        weights,
    }
}

const UNIT_NORM_SQ_TOL: f64 = 1e-3;
// Upper bound on chord length for two unit-ish vectors (|norm^2 - 1| <= 1e-3)
// within MATCH_TOLERANCE_DEG (5 deg): sqrt(2 * (1 - cos(5 deg) + 1e-3)) ~= 0.09804.
// Using cell size 0.105 > 0.09804 guarantees every valid match lies within the
// 3x3x3 neighborhood of the query direction's cell.
const SPATIAL_CELL_SIZE: f64 = 0.105;
// For norm^2 <= 1 + 1e-3, |coord| <= sqrt(1.001) < 1.0005, so
// floor(coord / 0.105) is in [-10, 9]; shifting by +10 maps into 0..20.
const SPATIAL_GRID_OFFSET: i32 = 10;
const SPATIAL_GRID_DIM: usize = 20;
const SPATIAL_GRID_CELLS: usize = SPATIAL_GRID_DIM * SPATIAL_GRID_DIM * SPATIAL_GRID_DIM;
const SPATIAL_INDEX_MIN_DIRS: usize = 32;

fn is_unit_direction(dir: [f32; 3]) -> bool {
    let x = f64::from(dir[0]);
    let y = f64::from(dir[1]);
    let z = f64::from(dir[2]);
    if !(x.is_finite() && y.is_finite() && z.is_finite()) {
        return false;
    }
    let norm_sq = x * x + y * y + z * z;
    (norm_sq - 1.0).abs() <= UNIT_NORM_SQ_TOL
}

fn all_unit_directions(cells: &[DirectionalFeatures]) -> bool {
    cells.iter().all(|cell| is_unit_direction(cell.direction))
}

fn spatial_cell_coords(dir: [f32; 3]) -> (usize, usize, usize) {
    let axis = |v: f32| -> usize {
        let bin = (f64::from(v) / SPATIAL_CELL_SIZE).floor() as i32 + SPATIAL_GRID_OFFSET;
        bin.clamp(0, (SPATIAL_GRID_DIM - 1) as i32) as usize
    };
    (axis(dir[0]), axis(dir[1]), axis(dir[2]))
}

fn spatial_cell_id(cx: usize, cy: usize, cz: usize) -> usize {
    (cx * SPATIAL_GRID_DIM + cy) * SPATIAL_GRID_DIM + cz
}

struct DirectionSpatialIndex {
    offsets: Vec<usize>,
    indices: Vec<usize>,
}

impl DirectionSpatialIndex {
    fn build(cells: &[DirectionalFeatures], is_unit: bool) -> Option<Self> {
        if !is_unit || cells.len() < SPATIAL_INDEX_MIN_DIRS {
            return None;
        }
        let mut counts = vec![0usize; SPATIAL_GRID_CELLS];
        for cell in cells {
            let (cx, cy, cz) = spatial_cell_coords(cell.direction);
            counts[spatial_cell_id(cx, cy, cz)] += 1;
        }
        let mut offsets = Vec::with_capacity(SPATIAL_GRID_CELLS + 1);
        let mut sum = 0usize;
        for &count in &counts {
            offsets.push(sum);
            sum += count;
        }
        offsets.push(sum);
        let mut cursor = offsets[..SPATIAL_GRID_CELLS].to_vec();
        let mut indices = vec![0usize; cells.len()];
        for (idx, cell) in cells.iter().enumerate() {
            let (cx, cy, cz) = spatial_cell_coords(cell.direction);
            let id = spatial_cell_id(cx, cy, cz);
            indices[cursor[id]] = idx;
            cursor[id] += 1;
        }
        Some(Self { offsets, indices })
    }
}

fn match_direction_pairs(
    first_cells: &[DirectionalFeatures],
    second_cells: &[DirectionalFeatures],
    first_is_unit: bool,
    second_index: Option<&DirectionSpatialIndex>,
) -> Vec<(usize, usize)> {
    let cos_limit = MATCH_TOLERANCE_DEG.to_radians().cos() - 1e-12;
    let mut candidates = Vec::with_capacity(first_cells.len());
    if let Some(index) = second_index.filter(|_| first_is_unit) {
        for (first_index, first_cell) in first_cells.iter().enumerate() {
            let fx = f64::from(first_cell.direction[0]);
            let fy = f64::from(first_cell.direction[1]);
            let fz = f64::from(first_cell.direction[2]);
            let (cx, cy, cz) = spatial_cell_coords(first_cell.direction);
            let x_lo = cx.saturating_sub(1);
            let x_hi = (cx + 1).min(SPATIAL_GRID_DIM - 1);
            let y_lo = cy.saturating_sub(1);
            let y_hi = (cy + 1).min(SPATIAL_GRID_DIM - 1);
            let z_lo = cz.saturating_sub(1);
            let z_hi = (cz + 1).min(SPATIAL_GRID_DIM - 1);
            let mut best: Option<(usize, f64)> = None;
            for nx in x_lo..=x_hi {
                let x_base = nx * SPATIAL_GRID_DIM;
                for ny in y_lo..=y_hi {
                    let xy_base = (x_base + ny) * SPATIAL_GRID_DIM;
                    for nz in z_lo..=z_hi {
                        let cell_id = xy_base + nz;
                        let start = index.offsets[cell_id];
                        let end = index.offsets[cell_id + 1];
                        for &second_index in &index.indices[start..end] {
                            let second_cell = &second_cells[second_index];
                            let dot = (fx * f64::from(second_cell.direction[0])
                                + fy * f64::from(second_cell.direction[1])
                                + fz * f64::from(second_cell.direction[2]))
                            .clamp(-1., 1.);
                            if dot >= cos_limit
                                && best.is_none_or(|(best_idx, best_dot)| {
                                    dot > best_dot || (dot == best_dot && second_index < best_idx)
                                })
                            {
                                best = Some((second_index, dot));
                            }
                        }
                    }
                }
            }
            if let Some((second_index, best_dot)) = best {
                let angle = best_dot.acos().to_degrees();
                if angle <= MATCH_TOLERANCE_DEG {
                    candidates.push((angle, first_index, second_index));
                }
            }
        }
    } else {
        for (first_index, first_cell) in first_cells.iter().enumerate() {
            let fx = f64::from(first_cell.direction[0]);
            let fy = f64::from(first_cell.direction[1]);
            let fz = f64::from(first_cell.direction[2]);
            let mut best: Option<(usize, f64)> = None;
            for (second_index, second_cell) in second_cells.iter().enumerate() {
                let dot = (fx * f64::from(second_cell.direction[0])
                    + fy * f64::from(second_cell.direction[1])
                    + fz * f64::from(second_cell.direction[2]))
                .clamp(-1., 1.);
                if dot >= cos_limit && best.is_none_or(|(_, best_dot)| dot > best_dot) {
                    best = Some((second_index, dot));
                }
            }
            if let Some((second_index, best_dot)) = best {
                let angle = best_dot.acos().to_degrees();
                if angle <= MATCH_TOLERANCE_DEG {
                    candidates.push((angle, first_index, second_index));
                }
            }
        }
    }
    candidates.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then(left.1.cmp(&right.1))
            .then(left.2.cmp(&right.2))
    });
    let mut used_first = vec![false; first_cells.len()];
    let mut used_second = vec![false; second_cells.len()];
    candidates
        .into_iter()
        .filter_map(|(_, first_index, second_index)| {
            let first_unused = !used_first[first_index];
            used_first[first_index] = true;
            if first_unused && !used_second[second_index] {
                used_second[second_index] = true;
                Some((first_index, second_index))
            } else {
                None
            }
        })
        .collect()
}

fn auditory_distance_one_way_with_pairs(
    first_features: &HrtfFeatures,
    second_features: &HrtfFeatures,
    pairs: &[(usize, usize)],
) -> Option<f32> {
    let total_first: f32 = first_features.weights.iter().copied().sum();
    let total_second: f32 = second_features.weights.iter().copied().sum();
    let shared_weight: f32 = pairs
        .iter()
        .map(|&(first_index, second_index)| {
            first_features.weights[first_index].min(second_features.weights[second_index])
        })
        .sum();
    if pairs.len() < 3 || shared_weight / total_first.max(total_second).max(1e-6) < 0.10 {
        return None;
    }
    let mut sum = 0.;
    let mut weight = 0.;
    for &(first_index, second_index) in pairs {
        let first_cell = &first_features.direction_features[first_index];
        let second_cell = &second_features.direction_features[second_index];
        let mut d = ((first_cell.itd_us - second_cell.itd_us) / 50.0).powi(2)
            + ((first_cell.ild_db - second_cell.ild_db) / 2.0).powi(2);
        for band_index in 0..ERB_BANDS {
            d += ((first_cell.left_erb_db[band_index] - second_cell.left_erb_db[band_index]) / 2.0)
                .powi(2)
                + ((first_cell.right_erb_db[band_index] - second_cell.right_erb_db[band_index])
                    / 2.0)
                    .powi(2);
        }
        let pair_weight = first_features
            .weights
            .get(first_index)
            .copied()
            .unwrap_or(1.)
            + second_features
                .weights
                .get(second_index)
                .copied()
                .unwrap_or(1.);
        sum += pair_weight * d / 58.;
        weight += pair_weight;
    }
    let coverage = weight.max(1e-6);
    let shared = shared_weight / total_first.max(total_second).max(1e-6);
    Some((sum / coverage).sqrt() + ((1. - shared).max(0.) * 10.))
}

fn auditory_distance_one_way(first: &SofaLibraryEntry, second: &SofaLibraryEntry) -> Option<f32> {
    let (Some(first_features), Some(second_features)) = (&first.features, &second.features) else {
        return None;
    };
    let first_is_unit = all_unit_directions(&first_features.direction_features);
    let second_index =
        if first_is_unit && first_features.direction_features.len() >= SPATIAL_INDEX_MIN_DIRS {
            let second_is_unit = all_unit_directions(&second_features.direction_features);
            DirectionSpatialIndex::build(&second_features.direction_features, second_is_unit)
        } else {
            None
        };
    let pairs = match_direction_pairs(
        &first_features.direction_features,
        &second_features.direction_features,
        first_is_unit,
        second_index.as_ref(),
    );
    auditory_distance_one_way_with_pairs(first_features, second_features, &pairs)
}

pub fn auditory_distance(first: &SofaLibraryEntry, second: &SofaLibraryEntry) -> Option<f32> {
    match (
        auditory_distance_one_way(first, second),
        auditory_distance_one_way(second, first),
    ) {
        (Some(left), Some(right)) => Some((left + right) * 0.5),
        _ => None,
    }
}

pub fn cluster_candidates(
    entries: &[SofaLibraryEntry],
    max_candidates: usize,
    current: Option<&str>,
) -> ClusterPlan {
    if max_candidates == 0 {
        return ClusterPlan::Bypassed {
            reason: "max-candidates is zero".into(),
        };
    }
    let mut pool: Vec<SofaLibraryEntry> = entries
        .iter()
        .filter(|e| {
            e.accepted && e.effective_role != SofaRole::Room && e.subject_kind == SubjectKind::Human
        })
        .cloned()
        .collect();
    pool.sort_by(|a, b| {
        a.effective_role
            .as_str()
            .cmp(b.effective_role.as_str())
            .then(a.content_sha256.cmp(&b.content_sha256))
    });
    pool.dedup_by(|left, right| {
        left.effective_role == right.effective_role && left.content_sha256 == right.content_sha256
    });
    pool.sort_by(|a, b| {
        a.subject_id
            .cmp(&b.subject_id)
            .then_with(|| a.content_sha256.cmp(&b.content_sha256))
    });
    if let Some(cur) = current {
        pool.retain(|e| e.sha256_hex != cur);
    }
    if pool.len() <= 1 {
        return ClusterPlan::Bypassed {
            reason: "insufficient eligible candidates".into(),
        };
    }
    if pool.iter().any(|entry| entry.features.is_none()) {
        return ClusterPlan::Bypassed {
            reason: "insufficient shared measured-cell coverage".into(),
        };
    }
    let n = pool.len();
    let mut grid_map: std::collections::HashMap<Vec<[u32; 3]>, usize> =
        std::collections::HashMap::new();
    let mut unique_grid_owners: Vec<usize> = Vec::new();
    let mut subject_grid_ids: Vec<usize> = Vec::with_capacity(n);
    for (idx, entry) in pool.iter().enumerate() {
        let features = entry.features.as_ref().expect("checked non-None above");
        let key: Vec<[u32; 3]> = features
            .direction_features
            .iter()
            .map(|cell| {
                [
                    cell.direction[0].to_bits(),
                    cell.direction[1].to_bits(),
                    cell.direction[2].to_bits(),
                ]
            })
            .collect();
        let grid_id = *grid_map.entry(key).or_insert_with(|| {
            let id = unique_grid_owners.len();
            unique_grid_owners.push(idx);
            id
        });
        subject_grid_ids.push(grid_id);
    }
    let num_grids = unique_grid_owners.len();
    let grid_is_unit: Vec<bool> = unique_grid_owners
        .iter()
        .map(|&owner| {
            let features = pool[owner]
                .features
                .as_ref()
                .expect("checked non-None above");
            all_unit_directions(&features.direction_features)
        })
        .collect();
    let grid_indices: Vec<Option<DirectionSpatialIndex>> = unique_grid_owners
        .iter()
        .enumerate()
        .map(|(grid_id, &owner)| {
            let features = pool[owner]
                .features
                .as_ref()
                .expect("checked non-None above");
            DirectionSpatialIndex::build(&features.direction_features, grid_is_unit[grid_id])
        })
        .collect();
    let total_grid_pairs = num_grids * num_grids;
    type GridPairMatch = (usize, Vec<(usize, usize)>);
    let cached_pairs: Vec<Vec<(usize, usize)>> = if total_grid_pairs >= 6 {
        let workers = thread::available_parallelism()
            .map(|c| c.get())
            .unwrap_or(1)
            .clamp(1, 8)
            .min(total_grid_pairs);
        let next = AtomicUsize::new(0);
        let shards: Vec<Vec<GridPairMatch>> = thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut local = Vec::new();
                        loop {
                            let idx = next.fetch_add(1, AtomicOrdering::Relaxed);
                            if idx >= total_grid_pairs {
                                break;
                            }
                            let g1 = idx / num_grids;
                            let g2 = idx % num_grids;
                            let f1 = pool[unique_grid_owners[g1]]
                                .features
                                .as_ref()
                                .expect("checked non-None above");
                            let f2 = pool[unique_grid_owners[g2]]
                                .features
                                .as_ref()
                                .expect("checked non-None above");
                            let matched = match_direction_pairs(
                                &f1.direction_features,
                                &f2.direction_features,
                                grid_is_unit[g1],
                                grid_indices[g2].as_ref(),
                            );
                            local.push((idx, matched));
                        }
                        local
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_default())
                .collect()
        });
        let mut flat = vec![Vec::new(); total_grid_pairs];
        for shard in shards {
            for (idx, value) in shard {
                flat[idx] = value;
            }
        }
        flat
    } else {
        (0..total_grid_pairs)
            .map(|idx| {
                let g1 = idx / num_grids;
                let g2 = idx % num_grids;
                let f1 = pool[unique_grid_owners[g1]]
                    .features
                    .as_ref()
                    .expect("checked non-None above");
                let f2 = pool[unique_grid_owners[g2]]
                    .features
                    .as_ref()
                    .expect("checked non-None above");
                match_direction_pairs(
                    &f1.direction_features,
                    &f2.direction_features,
                    grid_is_unit[g1],
                    grid_indices[g2].as_ref(),
                )
            })
            .collect()
    };

    let mut dist = vec![0.0f32; n * n];
    let mut pairs = Vec::with_capacity(n * (n - 1) / 2);
    for left in 0..n {
        for right in left + 1..n {
            pairs.push((left, right));
        }
    }
    let distance_cached = |left: usize, right: usize| -> Option<f32> {
        let f_left = pool[left].features.as_ref()?;
        let f_right = pool[right].features.as_ref()?;
        let g_left = subject_grid_ids[left];
        let g_right = subject_grid_ids[right];
        let lr = auditory_distance_one_way_with_pairs(
            f_left,
            f_right,
            &cached_pairs[g_left * num_grids + g_right],
        )?;
        let rl = auditory_distance_one_way_with_pairs(
            f_right,
            f_left,
            &cached_pairs[g_right * num_grids + g_left],
        )?;
        Some((lr + rl) * 0.5)
    };
    let pair_distances: Vec<Option<f32>> = if pairs.len() >= 6 {
        let workers = thread::available_parallelism()
            .map(|c| c.get())
            .unwrap_or(1)
            .clamp(1, 8)
            .min(pairs.len());
        let next = AtomicUsize::new(0);
        let shards: Vec<Vec<(usize, Option<f32>)>> = thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut local = Vec::new();
                        loop {
                            let idx = next.fetch_add(1, AtomicOrdering::Relaxed);
                            if idx >= pairs.len() {
                                break;
                            }
                            let (left, right) = pairs[idx];
                            local.push((idx, distance_cached(left, right)));
                        }
                        local
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_default())
                .collect()
        });
        let mut flat = vec![None; pairs.len()];
        for shard in shards {
            for (idx, value) in shard {
                flat[idx] = value;
            }
        }
        flat
    } else {
        pairs
            .iter()
            .map(|&(left, right)| distance_cached(left, right))
            .collect()
    };
    for (&(left, right), value) in pairs.iter().zip(pair_distances) {
        let Some(d) = value else {
            return ClusterPlan::Bypassed {
                reason: "insufficient shared measured-cell coverage".into(),
            };
        };
        dist[left * n + right] = d;
        dist[right * n + left] = d;
    }
    for i in 0..n {
        let features = pool[i].features.as_ref().expect("checked non-None above");
        let g = subject_grid_ids[i];
        let self_pairs = &cached_pairs[g * num_grids + g];
        dist[i * n + i] = auditory_distance_one_way_with_pairs(features, features, self_pairs)
            .map(|value| (value + value) * 0.5)
            .unwrap_or(f32::MAX);
    }
    let cluster_count = max_candidates.min(n);
    let mut medoid_indices: Vec<usize> = (0..cluster_count).collect();
    let mut is_medoid = vec![false; n];
    let mut nearest_slot = vec![0usize; n];
    let mut d_nearest = vec![0.0_f32; n];
    let mut d_second = vec![0.0_f32; n];
    let mut slot_deltas = vec![0.0_f64; cluster_count];
    let mut slot_unprunable = vec![false; cluster_count];
    let mut trial = vec![0usize; cluster_count];
    loop {
        let current_cost = pam_cost(&dist, n, &medoid_indices);
        is_medoid.fill(false);
        for &medoid in &medoid_indices {
            is_medoid[medoid] = true;
        }
        let mut current_cost_f64 = 0.0_f64;
        let mut base_unprunable = !current_cost.is_finite();
        for o in 0..n {
            let base = o * n;
            let mut first_dist = f32::MAX;
            let mut first_slot = 0usize;
            let mut second_dist = f32::MAX;
            for (slot, &medoid) in medoid_indices.iter().enumerate() {
                let d = dist[base + medoid];
                if d < first_dist {
                    second_dist = first_dist;
                    first_dist = d;
                    first_slot = slot;
                } else if d < second_dist {
                    second_dist = d;
                }
            }
            nearest_slot[o] = first_slot;
            d_nearest[o] = first_dist;
            d_second[o] = second_dist;
            if first_dist == f32::MAX || !first_dist.is_finite() {
                base_unprunable = true;
            } else {
                current_cost_f64 += f64::from(first_dist);
            }
        }
        let mut best = (current_cost, medoid_indices.clone());
        let mut best_keys: Option<Vec<(String, [u8; 32])>> = None;
        let mut best_pair: Option<(usize, usize)> = None;
        for candidate in 0..n {
            if is_medoid[candidate] {
                continue;
            }
            let mut base_delta = 0.0_f64;
            slot_deltas.fill(0.0_f64);
            slot_unprunable.fill(base_unprunable);
            if !base_unprunable {
                for o in 0..n {
                    let d_oc = dist[o * n + candidate];
                    let dn = d_nearest[o];
                    if d_oc < dn {
                        base_delta += f64::from(d_oc) - f64::from(dn);
                    } else {
                        let new_d = d_oc.min(d_second[o]);
                        if new_d == f32::MAX || !new_d.is_finite() {
                            slot_unprunable[nearest_slot[o]] = true;
                        } else {
                            slot_deltas[nearest_slot[o]] += f64::from(new_d) - f64::from(dn);
                        }
                    }
                }
            }
            for medoid_slot in 0..cluster_count {
                if !slot_unprunable[medoid_slot] {
                    let est_cost = current_cost_f64 + base_delta + slot_deltas[medoid_slot];
                    let scale = est_cost.abs().max(f64::from(best.0).abs()).max(1.0);
                    let tol = (n as f64) * f64::from(f32::EPSILON) * 4.0 * scale;
                    if est_cost > f64::from(best.0) + tol {
                        continue;
                    }
                }
                trial.copy_from_slice(&medoid_indices);
                trial[medoid_slot] = candidate;
                trial.sort_unstable();
                let cost = pam_cost(&dist, n, &trial);
                if cost < best.0 {
                    best = (cost, trial.clone());
                    best_keys = None;
                    best_pair = Some((medoid_slot, candidate));
                } else if cost == best.0 {
                    let trial_keys = medoid_keys(&pool, &trial);
                    let current_best_keys =
                        best_keys.get_or_insert_with(|| medoid_keys(&pool, &best.1));
                    let tie_wins = match trial_keys.cmp(current_best_keys) {
                        Ordering::Less => true,
                        Ordering::Equal => {
                            best_pair.is_some_and(|pair| (medoid_slot, candidate) < pair)
                        }
                        Ordering::Greater => false,
                    };
                    if tie_wins {
                        best = (cost, trial.clone());
                        *current_best_keys = trial_keys;
                        best_pair = Some((medoid_slot, candidate));
                    }
                }
            }
        }
        if best.0 >= current_cost {
            break;
        }
        medoid_indices = best.1;
    }
    let mut result = Vec::new();
    for (entry_idx, entry) in pool.iter().enumerate() {
        let (cluster_id, _) = medoid_indices
            .iter()
            .enumerate()
            .map(|(index, &medoid)| (index + 1, dist[entry_idx * n + medoid]))
            .min_by(|left, right| left.1.total_cmp(&right.1).then(left.0.cmp(&right.0)))
            .unwrap();
        if medoid_indices.contains(&entry_idx) {
            result.push(ClusterCandidate {
                eligible_elevation: entry.coverage.eligible_elevation,
                horizontal_ring_only: entry.coverage.horizontal_ring_only,
                entry: entry.clone(),
                cluster_id,
            });
        }
    }
    ClusterPlan::Clustered { candidates: result }
}

fn pam_cost(dist: &[f32], n: usize, medoids: &[usize]) -> f32 {
    (0..n)
        .map(|row| {
            let base = row * n;
            medoids
                .iter()
                .map(|&medoid| dist[base + medoid])
                .fold(f32::MAX, f32::min)
        })
        .sum()
}

fn medoid_keys(entries: &[SofaLibraryEntry], medoids: &[usize]) -> Vec<(String, [u8; 32])> {
    medoids
        .iter()
        .map(|index| {
            (
                entries[*index].subject_id.clone(),
                entries[*index].content_sha256,
            )
        })
        .collect()
}
pub fn build_candidates(
    entries: &[SofaLibraryEntry],
    max_candidates: usize,
    current: Option<&str>,
) -> ClusterPlan {
    cluster_candidates(entries, max_candidates, current)
}

pub fn validate_binaural(
    sofa_path: &Path,
    brir_path: Option<&Path>,
    hptf_fir: Option<&Path>,
    digest: Option<&str>,
) -> ValidationReport {
    let mut checks = Vec::new();
    let sofa_ok = inspect_file(sofa_path)
        .map(|entry| entry.accepted && entry.effective_role != SofaRole::Room)
        .unwrap_or(false);
    checks.push(ValidationCheck {
        name: "sofa".into(),
        ok: sofa_ok,
        detail: if sofa_ok {
            "valid SOFA".into()
        } else {
            "invalid SOFA".into()
        },
    });
    if let Some(path) = brir_path {
        let ok = ProfileKind::Brir
            .read(path.to_str().unwrap_or(""))
            .ok()
            .and_then(|bytes| {
                crate::brir_profile::PreparedBrir::from_file_bytes(
                    path.to_str().unwrap_or(""),
                    bytes,
                    None,
                )
                .ok()
            })
            .is_some();
        checks.push(ValidationCheck {
            name: "brir".into(),
            ok,
            detail: if ok {
                "readable BRIR".into()
            } else {
                "invalid BRIR".into()
            },
        });
    }
    if let Some(path) = hptf_fir {
        let bytes = ProfileKind::HptfFir
            .read(path.to_str().unwrap_or(""))
            .unwrap_or_default();
        let ok = parse_hptf_wave(&bytes).is_some();
        if let Some(expected) = digest {
            checks.push(ValidationCheck {
                name: "hptf-digest".into(),
                ok: ok && sha256_hex(&bytes).eq_ignore_ascii_case(expected),
                detail: "SHA-256".into(),
            });
        } else {
            checks.push(ValidationCheck {
                name: "hptf-fir".into(),
                ok,
                detail: "WAV/FIR size".into(),
            });
        }
    }
    ValidationReport {
        ok: checks.iter().all(|x| x.ok),
        checks,
    }
}

fn parse_hptf_wave(bytes: &[u8]) -> Option<(u16, usize)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut fmt = None;
    let mut data = None;
    while pos.checked_add(8)? <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len =
            usize::try_from(u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?)).ok()?;
        let payload = pos.checked_add(8)?;
        let end = payload.checked_add(len)?;
        let next = end.checked_add(len & 1)?;
        if next > bytes.len() {
            return None;
        }
        if id == b"fmt " && len >= 16 {
            if fmt.is_some() {
                return None;
            }
            fmt = Some(&bytes[payload..end]);
        } else if id == b"data" {
            if data.is_some() {
                return None;
            }
            data = Some(&bytes[payload..end]);
        }
        pos = next;
    }
    if pos != bytes.len() {
        return None;
    }
    let f = fmt?;
    let d = data?;
    let format = u16::from_le_bytes(f[0..2].try_into().ok()?);
    let channels = u16::from_le_bytes(f[2..4].try_into().ok()?);
    let rate = u32::from_le_bytes(f[4..8].try_into().ok()?);
    let bits = u16::from_le_bytes(f[14..16].try_into().ok()?);
    let (format, valid_bits) = if format == 0xfffe {
        if f.len() < 40 {
            return None;
        }
        let valid = u16::from_le_bytes(f[18..20].try_into().ok()?);
        let subformat = &f[24..40];
        let pcm = [
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38,
            0x9b, 0x71,
        ];
        let float = [
            0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38,
            0x9b, 0x71,
        ];
        let subtype = if subformat == pcm {
            1
        } else if subformat == float {
            3
        } else {
            return None;
        };
        (subtype, valid)
    } else {
        (format, bits)
    };
    if rate != 48_000 || !(channels == 1 || channels == 2) || valid_bits == 0 || valid_bits > bits {
        return None;
    }
    if !((format == 1 && matches!(bits, 16 | 24 | 32)) || (format == 3 && bits == 32)) {
        return None;
    }
    let bytes_per_sample = usize::from(bits / 8);
    let frame_bytes = bytes_per_sample.checked_mul(usize::from(channels))?;
    let block_align = u16::from_le_bytes(f[12..14].try_into().ok()?);
    let byte_rate = u32::from_le_bytes(f[8..12].try_into().ok()?);
    if frame_bytes == 0
        || usize::from(block_align) != frame_bytes
        || byte_rate != rate.checked_mul(u32::try_from(frame_bytes).ok()?)?
        || !d.len().is_multiple_of(frame_bytes)
    {
        return None;
    }
    let taps = d.len() / frame_bytes;
    if !(2..=65_536).contains(&taps) {
        return None;
    }
    for frame in d.chunks_exact(frame_bytes) {
        for sample in frame.chunks_exact(bytes_per_sample) {
            let value = match (format, bits) {
                (1, 16) => i16::from_le_bytes(sample.try_into().ok()?) as f32,
                (1, 24) => {
                    let raw = i32::from_le_bytes([
                        sample[0],
                        sample[1],
                        sample[2],
                        if sample[2] & 0x80 != 0 { 0xff } else { 0 },
                    ]);
                    raw as f32
                }
                (1, 32) => i32::from_le_bytes(sample.try_into().ok()?) as f32,
                (3, 32) => f32::from_le_bytes(sample.try_into().ok()?),
                _ => return None,
            };
            if !value.is_finite() {
                return None;
            }
        }
    }
    Some((channels, taps))
}

/// Bounded, root-confined path collection used by the inspection CLI.
pub fn collect_inspection_paths(
    mode: &str,
    input: &Path,
    root: Option<&Path>,
    max_files: usize,
    max_bytes: u64,
) -> Result<Vec<PathBuf>, String> {
    let root = root.unwrap_or_else(|| {
        if mode == "manifest" {
            input.parent().unwrap_or(input)
        } else {
            input
        }
    });
    let canonical_root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let mut paths = Vec::new();
    match mode {
        "files" => {
            if is_reparse_or_symlink(input)? {
                return Err("symlink or reparse point is not allowed".into());
            }
            paths.push(input.to_path_buf());
        }
        "directory" => {
            let mut visited_dirs = 0;
            collect_sofa_files_bounded(input, &mut paths, &mut visited_dirs, 0)?;
        }
        "manifest" => {
            if is_reparse_or_symlink(input)? {
                return Err("symlink or reparse point is not allowed".into());
            }
            let raw = read_limited(input, max_bytes.min(1_048_576))?;
            if raw.len() as u64 > 1_048_576 {
                return Err("manifest byte limit exceeded".into());
            }
            for line in String::from_utf8_lossy(&raw).lines() {
                let value = line.trim().trim_matches('"');
                if !value.is_empty() {
                    let candidate = PathBuf::from(value);
                    paths.push(if candidate.is_absolute() {
                        candidate
                    } else {
                        root.join(candidate)
                    });
                }
            }
        }
        _ => return Err("unknown inspection mode".into()),
    }
    paths.sort();
    paths.truncate(max_files);
    let mut total = 0u64;
    for path in &mut paths {
        let canonical = fs::canonicalize(&*path).map_err(|e| e.to_string())?;
        if !canonical.starts_with(&canonical_root) {
            return Err("path escapes root".into());
        }
        total = total.saturating_add(fs::metadata(&canonical).map_err(|e| e.to_string())?.len());
        if total > max_bytes {
            return Err("byte limit exceeded".into());
        }
        *path = strip_verbatim(canonical);
    }
    Ok(paths)
}

const MAX_SCAN_FILES: usize = 512;
const MAX_SCAN_DIRS: usize = 256;
const MAX_SCAN_DEPTH: usize = 8;

fn is_reparse_or_symlink(path: &Path) -> Result<bool, String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if metadata.file_type().is_symlink() {
        return Ok(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x0400 != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn collect_sofa_files_bounded(
    dir: &Path,
    paths: &mut Vec<PathBuf>,
    visited_dirs: &mut usize,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_SCAN_DEPTH {
        return Err("directory depth limit exceeded".into());
    }
    if *visited_dirs >= MAX_SCAN_DIRS {
        return Err("directory visit limit exceeded".into());
    }
    if is_reparse_or_symlink(dir)? {
        if depth == 0 {
            return Err("root directory cannot be a symlink or reparse point".into());
        }
        return Ok(());
    }
    *visited_dirs += 1;
    for item in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = item.map_err(|e| e.to_string())?.path();
        let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_sofa_files_bounded(&path, paths, visited_dirs, depth + 1)?;
        } else if metadata.is_file()
            && path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("sofa"))
        {
            if paths.len() >= MAX_SCAN_FILES {
                return Err("file count limit exceeded".into());
            }
            paths.push(path);
        }
    }
    Ok(())
}

pub fn bound_paths(
    mut paths: Vec<PathBuf>,
    root: Option<&Path>,
    max_bytes: u64,
) -> Result<Vec<PathBuf>, String> {
    let root = root
        .map(fs::canonicalize)
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut total = 0u64;
    for path in &mut paths {
        let canonical = fs::canonicalize(&path).map_err(|e| e.to_string())?;
        if let Some(root) = &root
            && !canonical.starts_with(root)
        {
            return Err("path escapes root".into());
        }
        total = total.saturating_add(fs::metadata(&canonical).map_err(|e| e.to_string())?.len());
        if total > max_bytes {
            return Err("byte limit exceeded".into());
        }
        *path = strip_verbatim(canonical);
    }
    Ok(paths)
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() >= 7
        && bytes.starts_with(b"\\\\?\\")
        && bytes[4].is_ascii_alphabetic()
        && bytes[5] == b':'
    {
        PathBuf::from(&text[4..])
    } else {
        path
    }
}

pub fn inspection_entry_json(entry: &SofaLibraryEntry, duplicate: bool) -> String {
    let reason = entry.reason.as_deref().unwrap_or("");
    let compensation = entry
        .brir_compensation
        .as_deref()
        .map(|x| format!("\"{}\"", json_escape(x)))
        .unwrap_or_else(|| "null".to_owned());
    format!(
        "{{\"type\":\"entry\",\"path\":\"{}\",\"sha256\":\"{}\",\"role\":\"{}\",\"subjectKind\":\"{}\",\"subjectId\":\"{}\",\"provenance\":{{\"title\":\"{}\",\"databaseName\":\"{}\"}},\"coverage\":{{\"eligibleElevation\":{},\"horizontalRingOnly\":{},\"largestGapDeg\":{}}},\"brirCompensation\":{},\"duplicate\":{},\"reason\":\"{}\"}}",
        json_escape(&entry.path),
        entry.sha256_hex,
        entry.effective_role.as_str(),
        entry.subject_kind.as_str(),
        json_escape(&entry.subject_id),
        json_escape(entry.provenance.title.as_deref().unwrap_or("")),
        json_escape(entry.provenance.database_name.as_deref().unwrap_or("")),
        entry.coverage.eligible_elevation,
        entry.coverage.horizontal_ring_only,
        entry.coverage.largest_gap_deg,
        compensation,
        duplicate,
        json_escape(reason)
    )
}

#[derive(Clone, Debug, Default)]
pub struct CandidateOptions {
    pub manifest_path: Option<PathBuf>,
    pub max_candidates: usize,
    pub current_path: Option<PathBuf>,
    pub library_id: Option<String>,
    pub approved_roots: Vec<PathBuf>,
}

fn candidate_string(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn manifest_arrays(value: &JsonValue) -> Vec<&JsonValue> {
    let mut libraries = Vec::new();
    if let Some(array) = object_value(value, "libraries").and_then(|v| match v {
        JsonValue::Array(items) => Some(items),
        _ => None,
    }) {
        libraries.extend(array);
    } else if let JsonValue::Array(items) = value {
        libraries.extend(items);
    } else {
        libraries.push(value);
    }
    libraries
}

fn path_is_unc(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.starts_with("\\\\") || text.starts_with("//")
}

fn confined_candidate_path(
    raw: &str,
    declared_root: &Path,
    approved_roots: &[PathBuf],
) -> Result<Option<PathBuf>, String> {
    let candidate = PathBuf::from(raw);
    if path_is_unc(&candidate) {
        return Ok(None);
    }
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        declared_root.join(candidate)
    };
    if is_reparse_or_symlink(&joined).unwrap_or(true) {
        return Ok(None);
    }
    let canonical = match fs::canonicalize(&joined) {
        Ok(path) => path,
        Err(_) => return Ok(None),
    };
    let allowed = approved_roots.iter().any(|root| {
        fs::canonicalize(root)
            .ok()
            .is_some_and(|approved| canonical.starts_with(approved))
    });
    if !allowed {
        return Ok(None);
    }
    Ok(Some(strip_verbatim(canonical)))
}

fn collect_manifest_paths(
    library: &JsonValue,
    manifest_parent: &Path,
    approved: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    if matches!(
        object_value(library, "enabled"),
        Some(JsonValue::Bool(false))
    ) {
        return Ok(Vec::new());
    }
    let declared_root = candidate_string(object_value(library, "root"))
        .or_else(|| candidate_string(object_value(library, "path")))
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_parent.to_path_buf());
    let declared_root = if declared_root.is_absolute() {
        declared_root
    } else {
        manifest_parent.join(declared_root)
    };
    let mut paths = Vec::new();
    for key in ["results", "entries", "inputs"] {
        let Some(JsonValue::Array(items)) = object_value(library, key) else {
            continue;
        };
        for item in items {
            let raw = match item {
                JsonValue::String(text) => Some(text.as_str()),
                JsonValue::Object(_) => candidate_string(object_value(item, "path"))
                    .or_else(|| candidate_string(object_value(item, "sofaPath"))),
                _ => None,
            };
            if let Some(raw) = raw
                && let Some(path) = confined_candidate_path(raw, &declared_root, approved)?
            {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

pub fn build_candidates_json_with_options(
    contents: &str,
    options: &CandidateOptions,
) -> Result<String, String> {
    let value = parse_json_bounded(contents)?;
    let manifest_parent = options
        .manifest_path
        .as_deref()
        .and_then(Path::parent)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut approved = options.approved_roots.clone();
    if approved.is_empty() {
        approved.push(manifest_parent.to_path_buf());
    }
    let mut paths = Vec::new();
    for library in manifest_arrays(&value) {
        if options
            .library_id
            .as_deref()
            .is_some_and(|id| candidate_string(object_value(library, "id")) != Some(id))
        {
            continue;
        }
        paths.extend(collect_manifest_paths(library, manifest_parent, &approved)?);
    }
    paths.sort();
    paths.dedup();
    let current_path = if let Some(path) = options.current_path.as_deref() {
        if is_reparse_or_symlink(path)? {
            return Err("current path is a symlink or reparse point".into());
        }
        let canonical = strip_verbatim(fs::canonicalize(path).map_err(|e| e.to_string())?);
        if !approved.is_empty()
            && !approved.iter().any(|root| {
                fs::canonicalize(root)
                    .ok()
                    .map(strip_verbatim)
                    .is_some_and(|base| canonical.starts_with(base))
            })
        {
            return Err("current path escapes approved roots".into());
        }
        Some(canonical)
    } else {
        None
    };
    let current_sha = options
        .current_path
        .as_deref()
        .and_then(|path| inspect_file(path).ok())
        .map(|entry| entry.sha256_hex);
    let mut entries = Vec::new();
    for inspected in inspect_paths_parallel(&paths, true) {
        if let Ok(entry) = inspected
            && entry.accepted
            && current_path
                .as_deref()
                .is_none_or(|current| current != Path::new(&entry.path))
            && current_sha
                .as_deref()
                .is_none_or(|sha| sha != entry.sha256_hex.as_str())
        {
            entries.push(entry);
        }
    }
    let max = options.max_candidates.clamp(2, 12);
    let plan = cluster_candidates(&entries, max, current_sha.as_deref());
    let control_path = current_path.clone();
    let mut out = String::from("{\"plan\":\"");
    let reason = match &plan {
        ClusterPlan::Bypassed { reason } => {
            out.push_str("bypassed\",\"reason\":\"");
            reason.clone()
        }
        ClusterPlan::Clustered { .. } => {
            out.push_str("clustered\",\"reason\":null");
            String::new()
        }
    };
    if !reason.is_empty() {
        out.push_str(&json_escape(&reason));
    }
    if matches!(plan, ClusterPlan::Bypassed { .. }) {
        out.push('"');
    }
    out.push_str(",\"control\":{\"kind\":\"");
    out.push_str(if control_path.is_some() {
        "current"
    } else {
        "builtin-h7"
    });
    out.push_str("\",\"clusterId\":\"control\",\"sofaPath\":");
    if let Some(path) = control_path {
        out.push_str(&format!("\"{}\"", json_escape(&path.display().to_string())));
    } else {
        out.push_str("null");
    }
    out.push_str(",\"label\":\"Control\"},\"candidates\":[");
    if let ClusterPlan::Clustered { candidates } = plan {
        for (index, candidate) in candidates.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let entry = &candidate.entry;
            out.push_str(&format!(
                "{{\"sha256\":\"{}\",\"path\":\"{}\",\"subjectId\":\"{}\",\"clusterId\":\"cluster-{}\",\"eligibleElevation\":{},\"horizontalRingOnly\":{}}}",
                entry.sha256_hex, json_escape(&entry.path), json_escape(&entry.subject_id),
                index, candidate.eligible_elevation, candidate.horizontal_ring_only
            ));
        }
    }
    out.push_str("]}");
    Ok(out)
}

pub fn build_candidates_json(
    contents: &str,
    max: usize,
    current: Option<&str>,
) -> Result<String, String> {
    build_candidates_json_with_options(
        contents,
        &CandidateOptions {
            max_candidates: max,
            current_path: current.map(PathBuf::from),
            ..CandidateOptions::default()
        },
    )
}

pub fn validate_binaural_json(
    sofa: &Path,
    brir: Option<&Path>,
    fir: Option<&Path>,
    digest: Option<&str>,
) -> Result<(bool, String), String> {
    let report = validate_binaural(sofa, brir, fir, digest);
    let checks = report
        .checks
        .iter()
        .map(|c| {
            format!(
                "{{\"name\":\"{}\",\"ok\":{},\"detail\":\"{}\"}}",
                json_escape(&c.name),
                c.ok,
                json_escape(&c.detail)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    Ok((
        report.ok,
        format!("{{\"ok\":{},\"checks\":[{}]}}", report.ok, checks),
    ))
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size > limit {
        return Err("configuration exceeds byte limit".into());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size as usize)
        .map_err(|e| e.to_string())?;
    bytes.resize(size as usize, 0);
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    if file.read(&mut [0]).map_err(|e| e.to_string())? != 0 {
        return Err("configuration grew while reading".into());
    }
    Ok(bytes)
}

#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    nodes: usize,
}

const JSON_MAX_DEPTH: usize = 32;
const JSON_MAX_NODES: usize = 65_536;
const JSON_MAX_OBJECT_MEMBERS: usize = 256;
const JSON_MAX_ARRAY_ELEMENTS: usize = 1_024;
const JSON_MAX_STRING_BYTES: usize = 65_536;
pub const JSON_MAX_INPUT_BYTES: usize = 1_048_576;

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            nodes: 0,
        }
    }

    fn parse(mut self) -> Result<JsonValue, String> {
        if self.bytes.len() > JSON_MAX_INPUT_BYTES {
            return Err("JSON input byte limit exceeded".into());
        }
        std::str::from_utf8(self.bytes).map_err(|_| "JSON input is not UTF-8")?;
        let value = self.value(0)?;
        self.ws();
        if self.pos == self.bytes.len() {
            Ok(value)
        } else {
            Err("trailing JSON tokens".into())
        }
    }

    fn ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth >= JSON_MAX_DEPTH {
            return Err("JSON nesting depth exceeded".into());
        }
        self.nodes = self
            .nodes
            .checked_add(1)
            .ok_or("JSON node count overflow")?;
        if self.nodes > JSON_MAX_NODES {
            return Err("JSON node count exceeded".into());
        }
        self.ws();
        match self.bytes.get(self.pos).copied() {
            Some(b'n') => self.literal(b"null", JsonValue::Null),
            Some(b't') => self.literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.literal(b"false", JsonValue::Bool(false)),
            Some(b'"') => Ok(JsonValue::String(self.string()?)),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err("invalid JSON value".into()),
        }
    }

    fn literal(&mut self, token: &[u8], value: JsonValue) -> Result<JsonValue, String> {
        if self.bytes.get(self.pos..self.pos + token.len()) == Some(token) {
            self.pos += token.len();
            Ok(value)
        } else {
            Err("invalid JSON literal".into())
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("JSON string expected".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(&byte) = self.bytes.get(self.pos) {
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escaped = *self.bytes.get(self.pos).ok_or("truncated escape")?;
                    self.pos += 1;
                    let ch = match escaped {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{0008}',
                        b'f' => '\u{000c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let high = self.hex4()?;
                            let code = if (0xd800..=0xdbff).contains(&high) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err("unpaired UTF-16 surrogate".into());
                                }
                                self.pos += 2;
                                let low = self.hex4()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err("invalid UTF-16 surrogate pair".into());
                                }
                                0x10000 + ((u32::from(high) - 0xd800) << 10) + u32::from(low)
                                    - 0xdc00
                            } else if (0xdc00..=0xdfff).contains(&high) {
                                return Err("unpaired UTF-16 surrogate".into());
                            } else {
                                u32::from(high)
                            };
                            char::from_u32(code).ok_or("invalid Unicode escape")?
                        }
                        _ => return Err("invalid JSON escape".into()),
                    };
                    out.push(ch);
                }
                0..=0x1f => return Err("control byte in JSON string".into()),
                b if b < 0x80 => out.push(char::from(b)),
                first => {
                    let width = if first & 0xe0 == 0xc0 {
                        2
                    } else if first & 0xf0 == 0xe0 {
                        3
                    } else if first & 0xf8 == 0xf0 {
                        4
                    } else {
                        return Err("invalid UTF-8 in JSON string".into());
                    };
                    let start = self.pos - 1;
                    let end = start + width;
                    let ch =
                        std::str::from_utf8(self.bytes.get(start..end).ok_or("truncated UTF-8")?)
                            .map_err(|_| "invalid UTF-8 in JSON string")?
                            .chars()
                            .next()
                            .ok_or("invalid UTF-8")?;
                    self.pos = end;
                    out.push(ch);
                }
            }
            if out.len() > JSON_MAX_STRING_BYTES {
                return Err("JSON string byte limit exceeded".into());
            }
        }
        Err("unterminated JSON string".into())
    }

    fn hex4(&mut self) -> Result<u16, String> {
        let digits = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or("truncated Unicode escape")?;
        self.pos += 4;
        digits.iter().try_fold(0u16, |value, digit| {
            let nibble = match digit {
                b'0'..=b'9' => digit - b'0',
                b'a'..=b'f' => digit - b'a' + 10,
                b'A'..=b'F' => digit - b'A' + 10,
                _ => return Err("invalid Unicode escape".into()),
            };
            Ok((value << 4) | u16::from(nibble))
        })
    }

    fn number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
            }
            _ => return Err("invalid JSON number".into()),
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            let before = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if before == self.pos {
                return Err("invalid JSON fraction".into());
            }
        }
        if self
            .bytes
            .get(self.pos)
            .is_some_and(|b| *b == b'e' || *b == b'E')
        {
            self.pos += 1;
            if self
                .bytes
                .get(self.pos)
                .is_some_and(|b| *b == b'+' || *b == b'-')
            {
                self.pos += 1;
            }
            let before = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if before == self.pos {
                return Err("invalid JSON exponent".into());
            }
        }
        let text =
            std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "invalid number")?;
        let number = text.parse::<f64>().map_err(|_| "invalid JSON number")?;
        if number.is_finite() {
            Ok(JsonValue::Number(number))
        } else {
            Err("non-finite JSON number".into())
        }
    }

    fn array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1;
        let mut values = Vec::new();
        self.ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(values));
        }
        loop {
            if values.len() >= JSON_MAX_ARRAY_ELEMENTS {
                return Err("JSON array element limit exceeded".into());
            }
            values.push(self.value(depth + 1)?);
            self.ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(values));
                }
                _ => return Err("invalid JSON array".into()),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1;
        let mut values = Vec::new();
        self.ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(values));
        }
        loop {
            if values.len() >= JSON_MAX_OBJECT_MEMBERS {
                return Err("JSON object member limit exceeded".into());
            }
            self.ws();
            let key = self.string()?;
            if values.iter().any(|(seen, _)| *seen == key) {
                return Err("duplicate JSON object key".into());
            }
            self.ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err("JSON object colon expected".into());
            }
            self.pos += 1;
            values.push((key, self.value(depth + 1)?));
            self.ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(values));
                }
                _ => return Err("invalid JSON object".into()),
            }
        }
    }
}

/// Parse an untrusted JSON document with the bounded limits used by the
/// inspection and calibration protocols.
pub fn parse_json_bounded(input: &str) -> Result<JsonValue, String> {
    JsonParser::new(input.as_bytes()).parse()
}

fn object_value<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(entries) => entries
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value),
        _ => None,
    }
}

pub fn json_object_field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    object_value(value, key)
}

pub fn json_string(value: Option<&JsonValue>) -> Option<&str> {
    string_value(value)
}

pub fn json_number(value: Option<&JsonValue>) -> Option<f64> {
    match value {
        Some(JsonValue::Number(number)) => Some(*number),
        _ => None,
    }
}

pub fn json_bool(value: Option<&JsonValue>) -> Option<bool> {
    match value {
        Some(JsonValue::Bool(value)) => Some(*value),
        _ => None,
    }
}

fn string_value(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn validate_libraries_value(value: &JsonValue) -> Result<Vec<String>, String> {
    let revision = object_value(value, "revision").ok_or("libraries revision is required")?;
    if !matches!(revision, JsonValue::Number(_)) {
        return Err("libraries revision must be numeric".into());
    }
    let libraries = match object_value(value, "libraries") {
        Some(JsonValue::Array(values)) => values,
        _ => return Err("libraries must be an array".into()),
    };
    let mut paths = Vec::new();
    for library in libraries {
        if string_value(object_value(library, "id")).is_none() {
            return Err("library id must be a string".into());
        }
        if let Some(path) = object_value(library, "path") {
            paths.push(
                string_value(Some(path))
                    .ok_or("library path must be a string")?
                    .to_owned(),
            );
        }
        if let Some(JsonValue::Array(entries)) = object_value(library, "entries") {
            for entry in entries {
                let path = object_value(entry, "path").ok_or("library entry path is required")?;
                paths.push(
                    string_value(Some(path))
                        .ok_or("library entry path must be a string")?
                        .to_owned(),
                );
            }
        } else if object_value(library, "entries").is_some() {
            return Err("library entries must be an array".into());
        }
    }
    Ok(paths)
}

pub fn validate_playback_config(config: &Path, libraries: Option<&Path>) -> ValidationReport {
    let mut checks = Vec::new();
    let bytes = match read_limited(config, 16 * 1024 * 1024) {
        Ok(bytes) => bytes,
        Err(error) => {
            return ValidationReport {
                ok: false,
                checks: vec![ValidationCheck {
                    name: "config".into(),
                    ok: false,
                    detail: error,
                }],
            };
        }
    };
    let value = match JsonParser::new(&bytes).parse() {
        Ok(value) => value,
        Err(error) => {
            return ValidationReport {
                ok: false,
                checks: vec![ValidationCheck {
                    name: "config".into(),
                    ok: false,
                    detail: error,
                }],
            };
        }
    };
    if !matches!(value, JsonValue::Object(_)) {
        return ValidationReport {
            ok: false,
            checks: vec![ValidationCheck {
                name: "config".into(),
                ok: false,
                detail: "configuration must be an object".into(),
            }],
        };
    }
    let binaural = object_value(&value, "binaural");
    for (name, path) in ["sofaFile", "brirFile"]
        .into_iter()
        .filter_map(|key| string_value(object_value(binaural?, key)).map(|path| (key, path)))
    {
        let ok = if name == "sofaFile" {
            inspect_file(Path::new(path))
                .map(|entry| entry.accepted && entry.effective_role != SofaRole::Room)
                .unwrap_or(false)
        } else {
            ProfileKind::Brir.read(path).is_ok()
        };
        checks.push(ValidationCheck {
            name: name.into(),
            ok,
            detail: if ok {
                "readable asset".into()
            } else {
                "invalid asset".into()
            },
        });
    }
    let calibration = object_value(&value, "outputProcessing")
        .and_then(|processing| object_value(processing, "headphoneCalibration"));
    let source =
        string_value(calibration.and_then(|c| object_value(c, "source"))).unwrap_or("bypass");
    if !matches!(source, "bypass" | "model-5128" | "personal") {
        checks.push(ValidationCheck {
            name: "hptf-source".into(),
            ok: false,
            detail: "unknown headphone calibration source".into(),
        });
    } else if source == "model-5128" || source == "personal" {
        let fir = string_value(calibration.and_then(|c| object_value(c, "firFile")));
        let digest = string_value(calibration.and_then(|c| object_value(c, "digest")));
        let (ok, detail) = if let Some(path) = fir {
            match ProfileKind::HptfFir
                .read(path)
                .ok()
                .and_then(|data| parse_hptf_wave(&data).map(|_| data))
            {
                Some(data) => {
                    let digest_ok = digest
                        .is_none_or(|expected| sha256_hex(&data).eq_ignore_ascii_case(expected));
                    (
                        digest_ok,
                        if digest_ok {
                            "valid HpTF FIR"
                        } else {
                            "SHA-256 mismatch"
                        },
                    )
                }
                None => (false, "invalid HpTF FIR"),
            }
        } else {
            (false, "FIR is required")
        };
        checks.push(ValidationCheck {
            name: "hptf-fir".into(),
            ok,
            detail: detail.into(),
        });
    }
    if let Some(path) = libraries {
        match read_limited(path, 16 * 1024 * 1024)
            .and_then(|data| JsonParser::new(&data).parse().map_err(|e| e.to_string()))
            .and_then(|value| validate_libraries_value(&value))
        {
            Ok(entries) => {
                checks.push(ValidationCheck {
                    name: "libraries".into(),
                    ok: true,
                    detail: "valid libraries".into(),
                });
                for entry in entries {
                    let ok = ProfileKind::Sofa.read(&entry).is_ok();
                    checks.push(ValidationCheck {
                        name: "library-sofa".into(),
                        ok,
                        detail: entry,
                    });
                }
            }
            Err(error) => checks.push(ValidationCheck {
                name: "libraries".into(),
                ok: false,
                detail: error,
            }),
        }
    }
    ValidationReport {
        ok: checks.iter().all(|check| check.ok),
        checks,
    }
}

pub fn validate_playback_config_json(
    config: &Path,
    libraries: Option<&Path>,
) -> Result<(bool, String), String> {
    let report = validate_playback_config(config, libraries);
    let checks = report
        .checks
        .iter()
        .map(|c| {
            format!(
                "{{\"name\":\"{}\",\"ok\":{},\"detail\":\"{}\"}}",
                json_escape(&c.name),
                c.ok,
                json_escape(&c.detail)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    Ok((
        report.ok,
        format!("{{\"ok\":{},\"checks\":[{}]}}", report.ok, checks),
    ))
}

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hptf_wave(
        format: u16,
        bits: u16,
        channels: u16,
        samples: &[u8],
        extensible: bool,
    ) -> Vec<u8> {
        let fmt_len = if extensible { 40usize } else { 16usize };
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&(fmt_len as u32).to_le_bytes());
        if extensible {
            bytes.extend_from_slice(&0xfffeu16.to_le_bytes());
        } else {
            bytes.extend_from_slice(&format.to_le_bytes());
        }
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        let block_align = channels * (bits / 8);
        bytes.extend_from_slice(&(48_000u32 * u32::from(block_align)).to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        if extensible {
            bytes.extend_from_slice(&22u16.to_le_bytes());
            bytes.extend_from_slice(&bits.to_le_bytes());
            bytes.extend_from_slice(&[0; 4]);
            let guid = if format == 1 {
                [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
            } else {
                [3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
            };
            bytes.extend_from_slice(&guid);
        }
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.push(0);
        bytes.push(0);
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        bytes.extend_from_slice(samples);
        if samples.len() & 1 != 0 {
            bytes.push(0);
        }
        let riff_len = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
        bytes
    }
    #[test]
    fn sha_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_hex(&million_a),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn json_escaping_covers_windows_controls_and_unicode() {
        let mut entry = SofaLibraryEntry {
            path: format!(
                "C:\\{}{}\\ears.sofa\r\t",
                char::from_u32(0x6d4b).unwrap(),
                char::from_u32(0x8bd5).unwrap()
            ),
            content_sha256: [0; 32],
            sha256_hex: "00".repeat(32),
            accepted: false,
            effective_role: SofaRole::Rejected,
            subject_kind: SubjectKind::Unknown,
            subject_id: format!(
                "{}{}\n",
                char::from_u32(0x8033).unwrap(),
                char::from_u32(0x673a).unwrap()
            ),
            provenance: Provenance::default(),
            coverage: CoverageMetrics::default(),
            measured_distances_m: Vec::new(),
            features: None,
            brir_compensation: None,
            reason: Some("bad\tpath".into()),
        };
        let json = inspection_entry_json(&entry, false);
        assert_eq!(entry.hrir_compensation(), HrirCompensation::Unknown);
        assert!(json.contains(&format!(
            "{}{}",
            char::from_u32(0x6d4b).unwrap(),
            char::from_u32(0x8bd5).unwrap()
        )));
        assert!(json.contains(&format!(
            "{}{}\\n",
            char::from_u32(0x8033).unwrap(),
            char::from_u32(0x673a).unwrap()
        )));
        entry.reason = Some("nul\0".into());
        assert!(inspection_entry_json(&entry, false).contains("\\u0000"));
    }
    #[test]
    fn features_are_full_sphere_weighted() {
        let k = crate::hrtf::Kernel::default();
        let f = compute_features(&[[1., 0., 0.], [0., 1., 0.]], &[1., 1.], &[k, k], &[0., 0.]);
        assert_eq!(f.values.len(), 58);
        assert!(f.values.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn compute_features_matches_previous_erb_dft_bit_for_bit() {
        fn old_response_db(ir: &[f32; 128], freq: f64) -> f32 {
            let step = std::f64::consts::TAU * freq / SAMPLE_RATE;
            let mut real = 0.;
            let mut imaginary = 0.;
            for (sample_index, &sample) in ir.iter().enumerate() {
                let phase = step * sample_index as f64;
                real += f64::from(sample) * phase.cos();
                imaginary += f64::from(sample) * -phase.sin();
            }
            (20. * (real.hypot(imaginary).max(1e-12).log10())) as f32
        }

        fn old_broadband_db(ir: &[f32; 128], centers: &[f64; ERB_BANDS]) -> f32 {
            let power = centers
                .iter()
                .map(|&f| 10f64.powf(f64::from(old_response_db(ir, f)) / 10.0))
                .sum::<f64>()
                / ERB_BANDS as f64;
            (10.0 * power.max(1e-12).log10()) as f32
        }

        // Verify the cached DFT table preserves the exact f64 phase operation order
        // (`step = TAU * freq / SAMPLE_RATE; phase = step * sample_index`).
        let centers = erb_centers();
        let table = erb_dft_table();
        for (band_index, &freq) in centers.iter().enumerate() {
            let step = std::f64::consts::TAU * freq / SAMPLE_RATE;
            for sample_index in 0..128 {
                let phase = step * sample_index as f64;
                assert_eq!(
                    table.cos[band_index][sample_index].to_bits(),
                    phase.cos().to_bits(),
                    "cos mismatch at band {band_index}, sample {sample_index}"
                );
                assert_eq!(
                    (-table.sin[band_index][sample_index]).to_bits(),
                    (-phase.sin()).to_bits(),
                    "sin mismatch at band {band_index}, sample {sample_index}"
                );
            }
        }

        let mut active_a = crate::hrtf::Kernel::default();
        let mut active_b = crate::hrtf::Kernel::default();
        for tap in 0..128 {
            let t = tap as f32;
            let env = (-t * 0.045).exp();
            active_a.ears[0][tap] = env * (0.19 * t + 0.3).sin() + 0.25 * env * (0.61 * t).cos();
            active_a.ears[1][tap] =
                0.7 * env * (0.19 * t - 0.8).sin() - 0.15 * env * (0.83 * t).cos();
            active_b.ears[0][tap] =
                0.5 * (-t * 0.03).exp() * (0.37 * t).cos() + if tap == 7 { 0.9 } else { 0.0 };
            active_b.ears[1][tap] = 1.1 * (-t * 0.05).exp() * (0.29 * t + 1.1).sin()
                + if tap == 12 { -0.6 } else { 0.0 };
        }
        let silent = crate::hrtf::Kernel::default();
        let mut near_zero = crate::hrtf::Kernel::default();
        near_zero.ears[0][0] = 1e-16;
        near_zero.ears[1][5] = -1e-16;

        let dirs = [
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [-1.0, 0.0, 0.0],
        ];
        let areas = [1.5, 2.25, 0.75, 1.0];
        let kernels = [active_a, active_b, silent, near_zero];
        let itds = [12.5, -8.25, 0.0, 0.5];

        let cached = compute_features(&dirs, &areas, &kernels, &itds);
        let mut max_abs_diff = 0.0f32;
        let mut expected_values = [0.0f32; 58];

        for (index, kernel) in kernels.iter().enumerate() {
            let cell = &cached.direction_features[index];
            let l_broad = old_broadband_db(&kernel.ears[0], &centers);
            let r_broad = old_broadband_db(&kernel.ears[1], &centers);
            let expected_ild = l_broad - r_broad;
            max_abs_diff = max_abs_diff.max((cell.ild_db - expected_ild).abs());
            assert_eq!(cell.ild_db.to_bits(), expected_ild.to_bits());

            let mut expected_left = [0.0f32; ERB_BANDS];
            let mut expected_right = [0.0f32; ERB_BANDS];
            for band_index in 0..ERB_BANDS {
                expected_left[band_index] = old_response_db(&kernel.ears[0], centers[band_index]);
                expected_right[band_index] = old_response_db(&kernel.ears[1], centers[band_index]);
                max_abs_diff = max_abs_diff
                    .max((cell.left_erb_db[band_index] - expected_left[band_index]).abs())
                    .max((cell.right_erb_db[band_index] - expected_right[band_index]).abs());
                assert_eq!(
                    cell.left_erb_db[band_index].to_bits(),
                    expected_left[band_index].to_bits()
                );
                assert_eq!(
                    cell.right_erb_db[band_index].to_bits(),
                    expected_right[band_index].to_bits()
                );
            }

            let weight = cached.weights[index];
            expected_values[0] += weight * cell.itd_us;
            expected_values[1] += weight * expected_ild;
            for band_index in 0..ERB_BANDS {
                expected_values[2 + band_index] += weight * expected_left[band_index];
                expected_values[30 + band_index] += weight * expected_right[band_index];
            }
        }

        for i in 0..58 {
            max_abs_diff = max_abs_diff.max((cached.values[i] - expected_values[i]).abs());
            assert_eq!(cached.values[i].to_bits(), expected_values[i].to_bits());
        }
        assert_eq!(max_abs_diff, 0.0);
    }

    #[test]
    fn hptf_wave_contract_accepts_pcm_and_extensible_variants() {
        let pcm16 = hptf_wave(1, 16, 1, &[0, 0, 1, 0], false);
        let pcm24 = hptf_wave(1, 24, 1, &[0, 0, 0, 1, 0, 0], false);
        let pcm32 = hptf_wave(1, 32, 1, &[0, 0, 0, 0, 1, 0, 0, 0], false);
        let float32 = hptf_wave(3, 32, 1, &[0, 0, 128, 63, 0, 0, 0, 64], false);
        let ext_pcm = hptf_wave(1, 24, 1, &[0, 0, 0, 1, 0, 0], true);
        let ext_float = hptf_wave(3, 32, 1, &[0, 0, 128, 63, 0, 0, 0, 64], true);
        for bytes in [pcm16, pcm24, pcm32, float32, ext_pcm, ext_float] {
            assert_eq!(parse_hptf_wave(&bytes), Some((1, 2)));
        }
    }

    #[test]
    fn hptf_wave_contract_rejects_bad_shape_rate_and_nonfinite_float() {
        let one_tap = hptf_wave(1, 16, 1, &[0, 0], false);
        assert!(parse_hptf_wave(&one_tap).is_none());
        let mut wrong_rate = hptf_wave(1, 16, 1, &[0, 0, 1, 0], false);
        wrong_rate[24..28].copy_from_slice(&44_100u32.to_le_bytes());
        assert!(parse_hptf_wave(&wrong_rate).is_none());
        let nan = hptf_wave(3, 32, 1, &[0, 0, 192, 127, 0, 0, 0, 64], false);
        assert!(parse_hptf_wave(&nan).is_none());
    }

    fn temp_config(name: &str, body: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("merula-{name}-{}.json", std::process::id()));
        fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn playback_config_validation_covers_default_and_hptf_fail_closed_paths() {
        let default = temp_config("binaural-default", "{}");
        assert!(validate_playback_config(&default, None).ok);
        let _ = fs::remove_file(default);

        let fir = std::env::temp_dir().join(format!("merula-hptf-{}.wav", std::process::id()));
        let bytes = hptf_wave(1, 16, 1, &[0, 0, 1, 0], false);
        fs::write(&fir, &bytes).unwrap();
        let escaped = fir.to_string_lossy().replace('\\', "\\\\");
        let digest = sha256_hex(&bytes);
        let valid = temp_config(
            "binaural-hptf-valid",
            &format!(
                r#"{{"outputProcessing":{{"headphoneCalibration":{{"source":"personal","firFile":"{escaped}","digest":"{digest}"}}}}}}"#
            ),
        );
        assert!(validate_playback_config(&valid, None).ok);
        let _ = fs::remove_file(valid);

        let missing = temp_config(
            "binaural-hptf-missing",
            "{\"outputProcessing\":{\"headphoneCalibration\":{\"source\":\"model-5128\"}}}",
        );
        assert!(!validate_playback_config(&missing, None).ok);
        let _ = fs::remove_file(missing);

        let bad_digest = temp_config(
            "binaural-hptf-bad-digest",
            &format!(
                r#"{{"outputProcessing":{{"headphoneCalibration":{{"source":"personal","firFile":"{escaped}","digest":"00"}}}}}}"#
            ),
        );
        assert!(!validate_playback_config(&bad_digest, None).ok);
        let _ = fs::remove_file(bad_digest);

        let bypass = temp_config(
            "binaural-hptf-bypass",
            "{\"outputProcessing\":{\"headphoneCalibration\":{\"source\":\"bypass\",\"firFile\":\"draft.wav\"}}}",
        );
        assert!(validate_playback_config(&bypass, None).ok);
        let _ = fs::remove_file(bypass);
        let _ = fs::remove_file(fir);
    }

    #[test]
    fn playback_json_parser_is_strict_and_scoped() {
        assert!(
            JsonParser::new(br#"{"source":"opentrack","nested":{"source":"model-5128"}}"#)
                .parse()
                .is_ok()
        );
        assert!(JsonParser::new(br#"{"x":1,"x":2}"#).parse().is_err());
        let parsed = JsonParser::new(br#"{"path":"C:\u6d4b\\ears.sofa"}"#)
            .parse()
            .unwrap();
        let expected_path = format!("C:{}\\ears.sofa", char::from_u32(0x6d4b).unwrap());
        assert_eq!(
            string_value(object_value(&parsed, "path")),
            Some(expected_path.as_str())
        );
        let config = JsonParser::new(
            br#"{"binaural":{"headTracking":{"source":"opentrack"}},"outputProcessing":{"headphoneCalibration":{"source":"model-5128"}}}"#,
        )
        .parse()
        .unwrap();
        assert_eq!(
            string_value(object_value(
                object_value(
                    object_value(&config, "outputProcessing").unwrap(),
                    "headphoneCalibration"
                )
                .unwrap(),
                "source"
            )),
            Some("model-5128")
        );
        let libraries = JsonParser::new(
            br#"{"revision":3,"libraries":[{"id":"listener-a","path":"C:\\a.sofa"},{"id":"listener-b","entries":[{"path":"C:\\b.sofa"}]}]}"#,
        )
        .parse()
        .unwrap();
        assert_eq!(validate_libraries_value(&libraries).unwrap().len(), 2);
        let null_libraries = JsonParser::new(br#"{"revision":3,"libraries":null}"#)
            .parse()
            .unwrap();
        assert!(validate_libraries_value(&null_libraries).is_err());
    }

    #[test]
    fn hptf_wave_rejects_duplicate_chunks_and_zero_valid_bits() {
        let mut duplicate = hptf_wave(1, 16, 1, &[0, 0, 1, 0], false);
        duplicate.extend_from_slice(b"data\x04\x00\x00\x00\x00\x00\x00\x00");
        let riff_len = (duplicate.len() - 8) as u32;
        duplicate[4..8].copy_from_slice(&riff_len.to_le_bytes());
        assert!(parse_hptf_wave(&duplicate).is_none());
        let mut extensible = hptf_wave(1, 24, 1, &[0, 0, 0, 1, 0, 0], true);
        extensible[38..40].copy_from_slice(&0u16.to_le_bytes());
        assert!(parse_hptf_wave(&extensible).is_none());
    }

    fn unprefiltered_auditory_distance_one_way(
        first: &SofaLibraryEntry,
        second: &SofaLibraryEntry,
    ) -> Option<f32> {
        let (Some(first_features), Some(second_features)) = (&first.features, &second.features)
        else {
            return None;
        };
        let mut candidates = Vec::new();
        for (first_index, first_cell) in first_features.direction_features.iter().enumerate() {
            let mut best: Option<(usize, f64)> = None;
            for (second_index, second_cell) in second_features.direction_features.iter().enumerate()
            {
                let dot = f64::from(first_cell.direction[0]) * f64::from(second_cell.direction[0])
                    + f64::from(first_cell.direction[1]) * f64::from(second_cell.direction[1])
                    + f64::from(first_cell.direction[2]) * f64::from(second_cell.direction[2]);
                let angle = dot.clamp(-1., 1.).acos().to_degrees();
                if angle <= MATCH_TOLERANCE_DEG && best.is_none_or(|(_, d)| angle < d) {
                    best = Some((second_index, angle));
                }
            }
            if let Some((second_index, angle)) = best {
                candidates.push((angle, first_index, second_index));
            }
        }
        candidates.sort_by(|left, right| {
            left.0
                .total_cmp(&right.0)
                .then(left.1.cmp(&right.1))
                .then(left.2.cmp(&right.2))
        });
        let mut used_first = std::collections::BTreeSet::new();
        let mut used_second = std::collections::BTreeSet::new();
        let pairs = candidates
            .into_iter()
            .filter_map(|(_, first_index, second_index)| {
                if used_first.insert(first_index) && used_second.insert(second_index) {
                    Some((first_index, second_index))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let total_first: f32 = first_features.weights.iter().copied().sum();
        let total_second: f32 = second_features.weights.iter().copied().sum();
        let shared_weight: f32 = pairs
            .iter()
            .map(|(first_index, second_index)| {
                first_features.weights[*first_index].min(second_features.weights[*second_index])
            })
            .sum();
        if pairs.len() < 3 || shared_weight / total_first.max(total_second).max(1e-6) < 0.10 {
            return None;
        }
        let mut sum = 0.;
        let mut weight = 0.;
        for (first_index, second_index) in pairs {
            let first_cell = &first_features.direction_features[first_index];
            let second_cell = &second_features.direction_features[second_index];
            let mut d = ((first_cell.itd_us - second_cell.itd_us) / 50.0).powi(2)
                + ((first_cell.ild_db - second_cell.ild_db) / 2.0).powi(2);
            for band_index in 0..ERB_BANDS {
                d += ((first_cell.left_erb_db[band_index] - second_cell.left_erb_db[band_index])
                    / 2.0)
                    .powi(2)
                    + ((first_cell.right_erb_db[band_index]
                        - second_cell.right_erb_db[band_index])
                        / 2.0)
                        .powi(2);
            }
            let pair_weight = first_features
                .weights
                .get(first_index)
                .copied()
                .unwrap_or(1.)
                + second_features
                    .weights
                    .get(second_index)
                    .copied()
                    .unwrap_or(1.);
            sum += pair_weight * d / 58.;
            weight += pair_weight;
        }
        let coverage = weight.max(1e-6);
        let shared = shared_weight / total_first.max(total_second).max(1e-6);
        Some((sum / coverage).sqrt() + ((1. - shared).max(0.) * 10.))
    }

    fn unprefiltered_auditory_distance(
        first: &SofaLibraryEntry,
        second: &SofaLibraryEntry,
    ) -> Option<f32> {
        match (
            unprefiltered_auditory_distance_one_way(first, second),
            unprefiltered_auditory_distance_one_way(second, first),
        ) {
            (Some(left), Some(right)) => Some((left + right) * 0.5),
            _ => None,
        }
    }

    fn uncached_cluster_candidates(
        entries: &[SofaLibraryEntry],
        max_candidates: usize,
        current: Option<&str>,
    ) -> ClusterPlan {
        if max_candidates == 0 {
            return ClusterPlan::Bypassed {
                reason: "max-candidates is zero".into(),
            };
        }
        let mut pool: Vec<SofaLibraryEntry> = entries
            .iter()
            .filter(|e| {
                e.accepted
                    && e.effective_role != SofaRole::Room
                    && e.subject_kind == SubjectKind::Human
            })
            .cloned()
            .collect();
        pool.sort_by(|a, b| {
            a.effective_role
                .as_str()
                .cmp(b.effective_role.as_str())
                .then(a.content_sha256.cmp(&b.content_sha256))
        });
        pool.dedup_by(|left, right| {
            left.effective_role == right.effective_role
                && left.content_sha256 == right.content_sha256
        });
        pool.sort_by(|a, b| {
            a.subject_id
                .cmp(&b.subject_id)
                .then_with(|| a.content_sha256.cmp(&b.content_sha256))
        });
        if let Some(cur) = current {
            pool.retain(|e| e.sha256_hex != cur);
        }
        if pool.len() <= 1 {
            return ClusterPlan::Bypassed {
                reason: "insufficient eligible candidates".into(),
            };
        }
        for left in 0..pool.len() {
            for right in left + 1..pool.len() {
                if unprefiltered_auditory_distance(&pool[left], &pool[right]).is_none() {
                    return ClusterPlan::Bypassed {
                        reason: "insufficient shared measured-cell coverage".into(),
                    };
                }
            }
        }
        let cluster_count = max_candidates.min(pool.len());
        let mut medoid_indices: Vec<usize> = (0..cluster_count).collect();
        loop {
            let current_cost: f32 = pool
                .iter()
                .map(|entry| {
                    medoid_indices
                        .iter()
                        .map(|medoid| {
                            unprefiltered_auditory_distance(entry, &pool[*medoid])
                                .unwrap_or(f32::MAX)
                        })
                        .fold(f32::MAX, f32::min)
                })
                .sum();
            let mut best = (current_cost, medoid_indices.clone());
            for medoid_slot in 0..medoid_indices.len() {
                for candidate in 0..pool.len() {
                    if medoid_indices.contains(&candidate) {
                        continue;
                    }
                    let mut trial = medoid_indices.clone();
                    trial[medoid_slot] = candidate;
                    trial.sort_unstable();
                    let cost: f32 = pool
                        .iter()
                        .map(|entry| {
                            trial
                                .iter()
                                .map(|medoid| {
                                    unprefiltered_auditory_distance(entry, &pool[*medoid])
                                        .unwrap_or(f32::MAX)
                                })
                                .fold(f32::MAX, f32::min)
                        })
                        .sum();
                    if cost < best.0
                        || (cost == best.0
                            && medoid_keys(&pool, &trial) < medoid_keys(&pool, &best.1))
                    {
                        best = (cost, trial);
                    }
                }
            }
            if best.0 >= current_cost {
                break;
            }
            medoid_indices = best.1;
        }
        let mut result = Vec::new();
        for entry in pool.iter() {
            let (cluster_id, _) = medoid_indices
                .iter()
                .enumerate()
                .map(|(index, medoid)| {
                    (
                        index + 1,
                        unprefiltered_auditory_distance(entry, &pool[*medoid]).unwrap(),
                    )
                })
                .min_by(|left, right| left.1.total_cmp(&right.1).then(left.0.cmp(&right.0)))
                .unwrap();
            if medoid_indices
                .iter()
                .any(|medoid| std::ptr::eq(entry, &pool[*medoid]))
            {
                result.push(ClusterCandidate {
                    eligible_elevation: entry.coverage.eligible_elevation,
                    horizontal_ring_only: entry.coverage.horizontal_ring_only,
                    entry: entry.clone(),
                    cluster_id,
                });
            }
        }
        ClusterPlan::Clustered { candidates: result }
    }

    fn synthetic_subject(
        id: usize,
        directions: &[[f32; 3]],
        itd_offset: f32,
        ild_offset: f32,
        erb_bias: f32,
    ) -> SofaLibraryEntry {
        let mut sha = [0u8; 32];
        sha[0] = id as u8;
        sha[31] = (id as u8).wrapping_mul(31);
        let weight = 1.0 / directions.len() as f32;
        let direction_features: Vec<DirectionalFeatures> = directions
            .iter()
            .enumerate()
            .map(|(dir_idx, &direction)| {
                let mut left_erb_db = [0.0_f32; ERB_BANDS];
                let mut right_erb_db = [0.0_f32; ERB_BANDS];
                for band in 0..ERB_BANDS {
                    let phase = (dir_idx as f32 * 0.13 + band as f32 * 0.27).sin();
                    left_erb_db[band] = erb_bias + phase * 1.5;
                    right_erb_db[band] = -erb_bias * 0.5 + phase * 1.2;
                }
                DirectionalFeatures {
                    direction,
                    itd_us: itd_offset + direction[1] * 250.0,
                    ild_db: ild_offset + direction[1] * 6.0,
                    left_erb_db,
                    right_erb_db,
                }
            })
            .collect();
        SofaLibraryEntry {
            path: format!("synthetic-{id}.sofa"),
            content_sha256: sha,
            sha256_hex: format!("{id:064x}"),
            accepted: true,
            effective_role: SofaRole::HumanHrtf,
            subject_kind: SubjectKind::Human,
            subject_id: format!("subj-{id:02}"),
            provenance: Provenance::default(),
            coverage: CoverageMetrics {
                horizontal_ring_only: false,
                eligible_elevation: true,
                largest_gap_deg: 10,
                measured_directions: directions.len(),
                sample_rates_hz: vec![48_000],
            },
            measured_distances_m: vec![1.5; directions.len()],
            features: Some(HrtfFeatures {
                values: [0.0; 58],
                direction_features,
                weights: vec![weight; directions.len()],
            }),
            brir_compensation: None,
            reason: None,
        }
    }

    fn sphere_grid(count: usize, jitter_deg: f64) -> Vec<[f32; 3]> {
        let golden_angle = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
        (0..count)
            .map(|idx| {
                let y = 1.0 - (idx as f64 / (count - 1).max(1) as f64) * 2.0;
                let radius = (1.0 - y * y).max(0.0).sqrt();
                let theta = golden_angle * idx as f64 + jitter_deg.to_radians();
                let x = theta.cos() * radius;
                let z = theta.sin() * radius;
                let norm = (x * x + y * y + z * z).sqrt();
                [(x / norm) as f32, (y / norm) as f32, (z / norm) as f32]
            })
            .collect()
    }

    #[test]
    fn cached_clustering_and_prefiltered_distance_match_uncached_reference() {
        let base_grid = sphere_grid(64, 0.0);
        // Include boundary-angle perturbations right around MATCH_TOLERANCE_DEG (5.0 deg).
        let boundary_offsets_deg = [0.0, 2.5, 4.999, 5.0, 5.001, -4.999, -5.001, 1.25];
        let mut entries = Vec::new();
        for idx in 0..10 {
            let jitter = boundary_offsets_deg[idx % boundary_offsets_deg.len()];
            let grid = if idx < 8 {
                sphere_grid(64, jitter)
            } else {
                base_grid.clone()
            };
            // Place subjects in distinct clusters plus a tie-breaking pair (8 & 9).
            let cluster = idx % 3;
            let (itd, ild, erb) = match idx {
                8 | 9 => (120.0, 3.0, 4.5),
                _ => (
                    (cluster as f32) * 80.0 + (idx as f32) * 7.5,
                    (cluster as f32) * 2.5 + (idx as f32) * 0.4,
                    (cluster as f32) * 3.0 - (idx as f32) * 0.3,
                ),
            };
            entries.push(synthetic_subject(idx, &grid, itd, ild, erb));
        }

        // Verify exact f32::to_bits() parity of cosine-prefiltered auditory_distance
        // on grids where each direction has a unique minimum-angle match.
        for left in 0..entries.len() {
            for right in 0..entries.len() {
                let fast = auditory_distance(&entries[left], &entries[right]);
                let reference = unprefiltered_auditory_distance(&entries[left], &entries[right]);
                assert_eq!(
                    fast.map(f32::to_bits),
                    reference.map(f32::to_bits),
                    "distance mismatch for pair ({left}, {right}): fast={fast:?}, ref={reference:?}"
                );
            }
        }

        fn assert_cluster_plans_equal(fast: &ClusterPlan, expected: &ClusterPlan) {
            match (fast, expected) {
                (
                    ClusterPlan::Clustered { candidates: fast },
                    ClusterPlan::Clustered {
                        candidates: expected,
                    },
                ) => {
                    assert_eq!(fast.len(), expected.len());
                    for (got, want) in fast.iter().zip(expected.iter()) {
                        assert_eq!(got.cluster_id, want.cluster_id);
                        assert_eq!(got.eligible_elevation, want.eligible_elevation);
                        assert_eq!(got.horizontal_ring_only, want.horizontal_ring_only);
                        assert_eq!(got.entry.subject_id, want.entry.subject_id);
                        assert_eq!(got.entry.content_sha256, want.entry.content_sha256);
                    }
                }
                (
                    ClusterPlan::Bypassed { reason: fast },
                    ClusterPlan::Bypassed { reason: expected },
                ) => {
                    assert_eq!(fast, expected);
                }
                (got, want) => {
                    panic!("ClusterPlan variant mismatch: got={got:?}, want={want:?}");
                }
            }
        }

        // Verify exact ClusterPlan parity across multiple max_candidates and current exclusions.
        for max_candidates in [1, 2, 3, 4] {
            for current in [None, Some(entries[0].sha256_hex.as_str())] {
                let fast_plan = cluster_candidates(&entries, max_candidates, current);
                let ref_plan = uncached_cluster_candidates(&entries, max_candidates, current);
                assert_cluster_plans_equal(&fast_plan, &ref_plan);
            }
        }

        // Verify shared-grid parity (single unique grid across all subjects, D >= 32).
        let shared_entries: Vec<SofaLibraryEntry> = (0..8)
            .map(|idx| {
                let cluster = idx % 3;
                let (itd, ild, erb) = match idx {
                    6 | 7 => (90.0, 2.0, 3.0),
                    _ => (
                        (cluster as f32) * 70.0 + (idx as f32) * 6.0,
                        (cluster as f32) * 2.0 + (idx as f32) * 0.35,
                        (cluster as f32) * 2.5 - (idx as f32) * 0.25,
                    ),
                };
                synthetic_subject(20 + idx, &base_grid, itd, ild, erb)
            })
            .collect();
        for left in 0..shared_entries.len() {
            for right in 0..shared_entries.len() {
                let fast = auditory_distance(&shared_entries[left], &shared_entries[right]);
                let reference =
                    unprefiltered_auditory_distance(&shared_entries[left], &shared_entries[right]);
                assert_eq!(
                    fast.map(f32::to_bits),
                    reference.map(f32::to_bits),
                    "shared-grid distance mismatch for pair ({left}, {right})"
                );
            }
        }
        for max_candidates in [1, 2, 3, 4] {
            let fast_plan = cluster_candidates(&shared_entries, max_candidates, None);
            let ref_plan = uncached_cluster_candidates(&shared_entries, max_candidates, None);
            assert_cluster_plans_equal(&fast_plan, &ref_plan);
        }

        // Verify duplicate-direction parity (exact equal-dot tie-breaking and non-zero self-distance).
        let mut dup_grid = sphere_grid(60, 0.0);
        for dup_idx in 0..6 {
            dup_grid.push(dup_grid[dup_idx]);
        }
        let mut dup_jitter_grid = sphere_grid(60, 1.5);
        for dup_idx in 0..6 {
            dup_jitter_grid.push(dup_jitter_grid[dup_idx]);
        }
        let dup_entries: Vec<SofaLibraryEntry> = (0..6)
            .map(|idx| {
                let grid = if idx % 2 == 0 {
                    &dup_grid
                } else {
                    &dup_jitter_grid
                };
                synthetic_subject(
                    40 + idx,
                    grid,
                    (idx as f32) * 35.0,
                    (idx as f32) * 1.2,
                    (idx as f32) * 1.5,
                )
            })
            .collect();
        for left in 0..dup_entries.len() {
            for right in 0..dup_entries.len() {
                let fast = auditory_distance(&dup_entries[left], &dup_entries[right]);
                let reference =
                    unprefiltered_auditory_distance(&dup_entries[left], &dup_entries[right]);
                assert_eq!(
                    fast.map(f32::to_bits),
                    reference.map(f32::to_bits),
                    "duplicate-direction distance mismatch for pair ({left}, {right})"
                );
            }
        }
        for max_candidates in [1, 2, 3] {
            let fast_plan = cluster_candidates(&dup_entries, max_candidates, None);
            let ref_plan = uncached_cluster_candidates(&dup_entries, max_candidates, None);
            assert_cluster_plans_equal(&fast_plan, &ref_plan);
        }

        // Verify non-unit direction fallback parity on D >= 32 grids (norm outside 1 +/- 1e-3).
        let scaled_down_grid: Vec<[f32; 3]> = base_grid
            .iter()
            .map(|&[x, y, z]| [x * 0.99, y * 0.99, z * 0.99])
            .collect();
        let scaled_up_grid: Vec<[f32; 3]> = base_grid
            .iter()
            .map(|&[x, y, z]| [x * 1.01, y * 1.01, z * 1.01])
            .collect();
        let non_unit_entries = vec![
            synthetic_subject(60, &base_grid, 0.0, 0.0, 0.0),
            synthetic_subject(61, &scaled_down_grid, 45.0, 1.5, 2.0),
            synthetic_subject(62, &scaled_up_grid, 90.0, 3.0, 4.0),
            synthetic_subject(63, &scaled_down_grid, -40.0, -1.5, -2.0),
        ];
        for left in 0..non_unit_entries.len() {
            for right in 0..non_unit_entries.len() {
                let fast = auditory_distance(&non_unit_entries[left], &non_unit_entries[right]);
                let reference = unprefiltered_auditory_distance(
                    &non_unit_entries[left],
                    &non_unit_entries[right],
                );
                assert_eq!(
                    fast.map(f32::to_bits),
                    reference.map(f32::to_bits),
                    "non-unit distance mismatch for pair ({left}, {right})"
                );
            }
        }
        for max_candidates in [1, 2] {
            let fast_plan = cluster_candidates(&non_unit_entries, max_candidates, None);
            let ref_plan = uncached_cluster_candidates(&non_unit_entries, max_candidates, None);
            assert_cluster_plans_equal(&fast_plan, &ref_plan);
        }

        // Verify early ClusterPlan::Bypassed when a subject has <3 directions (self-distance=None).
        let disjoint = synthetic_subject(99, &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], 0.0, 0.0, 0.0);
        assert!(auditory_distance(&disjoint, &disjoint).is_none());
        let mut with_disjoint = entries[..3].to_vec();
        with_disjoint.push(disjoint);
        let fast_disjoint = cluster_candidates(&with_disjoint, 2, None);
        let ref_disjoint = uncached_cluster_candidates(&with_disjoint, 2, None);
        assert_cluster_plans_equal(&fast_disjoint, &ref_disjoint);
        assert!(matches!(
            fast_disjoint,
            ClusterPlan::Bypassed { reason } if reason == "insufficient shared measured-cell coverage"
        ));

        // Verify early ClusterPlan::Bypassed when a subject has zero weights (self-distance=None).
        let mut zero_weight = synthetic_subject(98, &base_grid, 10.0, 0.5, 0.2);
        zero_weight.features.as_mut().unwrap().weights.fill(0.0);
        assert!(auditory_distance(&zero_weight, &zero_weight).is_none());
        let mut with_zero_weight = entries[..3].to_vec();
        with_zero_weight.push(zero_weight);
        let fast_zero_weight = cluster_candidates(&with_zero_weight, 2, None);
        let ref_zero_weight = uncached_cluster_candidates(&with_zero_weight, 2, None);
        assert_cluster_plans_equal(&fast_zero_weight, &ref_zero_weight);
        assert!(matches!(
            fast_zero_weight,
            ClusterPlan::Bypassed { reason } if reason == "insufficient shared measured-cell coverage"
        ));

        // Verify diagonal self-distance=None parity when all off-diagonal pairs are Some(_).
        // Non-unit directions (norm 0.5 vs norm 2.0) yield dot(self, self) = 0.25 (> 5 deg,
        // so self-distance is None) while off-diagonal dot(0.5, 2.0) = 1.0 (0 deg, Some).
        // With unwrap_or(f32::MAX), PAM rejects degen_self as a medoid just like the uncached
        // reference; unwrap_or(0.0) would treat degen_self as zero self-cost and select it.
        let half_axes = [[0.5, 0.0, 0.0], [0.0, 0.5, 0.0], [0.0, 0.0, 0.5]];
        let double_axes = [[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]];
        let degen_self = synthetic_subject(0, &half_axes, 0.0, 0.0, 0.0);
        let peer_b = synthetic_subject(1, &double_axes, -100.0, -4.0, -3.0);
        let peer_c = synthetic_subject(2, &double_axes, 100.0, 4.0, 3.0);
        assert!(auditory_distance(&degen_self, &degen_self).is_none());
        assert!(auditory_distance(&peer_b, &peer_b).is_some());
        assert!(auditory_distance(&peer_c, &peer_c).is_some());
        assert!(auditory_distance(&degen_self, &peer_b).is_some());
        assert!(auditory_distance(&degen_self, &peer_c).is_some());
        assert!(auditory_distance(&peer_b, &peer_c).is_some());
        let degen_pool = vec![degen_self, peer_b, peer_c];
        let fast_degen = cluster_candidates(&degen_pool, 1, None);
        let ref_degen = uncached_cluster_candidates(&degen_pool, 1, None);
        assert_cluster_plans_equal(&fast_degen, &ref_degen);
        match fast_degen {
            ClusterPlan::Clustered { candidates } => {
                assert_eq!(candidates.len(), 1);
                assert_eq!(candidates[0].entry.subject_id, "subj-01");
            }
            other => panic!("expected Clustered plan for degen_pool, got {other:?}"),
        }
    }

    #[test]
    fn bounded_json_preserves_typed_scalars_and_rejects_limits() {
        let value = parse_json_bounded(r#"{"flag":false,"number":1.25}"#).unwrap();
        assert_eq!(json_bool(json_object_field(&value, "flag")), Some(false));
        assert_eq!(json_number(json_object_field(&value, "number")), Some(1.25));
        assert!(parse_json_bounded(&format!("{}{}", "[".repeat(33), "]".repeat(33))).is_err());
        assert!(
            parse_json_bounded(&format!("\"{}\"", "x".repeat(JSON_MAX_STRING_BYTES + 1))).is_err()
        );
        assert!(
            parse_json_bounded(&format!(
                "[{}]",
                vec!["0"; JSON_MAX_ARRAY_ELEMENTS + 1].join(",")
            ))
            .is_err()
        );
        assert!(parse_json_bounded(&" ".repeat(JSON_MAX_INPUT_BYTES + 1)).is_err());
    }

    #[test]
    fn bounded_json_rejects_non_finite_and_duplicate_keys() {
        assert!(parse_json_bounded(r#"{"x":NaN}"#).is_err());
        assert!(parse_json_bounded(r#"{"x":1e999}"#).is_err());
        assert!(parse_json_bounded(r#"{"x":1,"x":2}"#).is_err());
    }
}
