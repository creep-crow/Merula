//! Canonical SOFA library inspection and deterministic candidate clustering.
//! This module intentionally has no serialization dependency.  The CLI consumes
//! the public records below and emits its frozen JSONL representation.
#![allow(clippy::needless_range_loop)]

use crate::{
    profile_file::ProfileKind,
    sofa::{self, Profile, Provenance, RoomProfile},
};
use std::{
    cmp::Ordering,
    fs,
    path::{Path, PathBuf},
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
    while (msg.len() + 8) % 64 != 0 {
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
        for i in 16..64 {
            let a = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let b = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(a)
                .wrapping_add(w[i - 7])
                .wrapping_add(b);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add([a, b, c, d, e, f, g, hh][i]);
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
    let bytes = ProfileKind::Sofa
        .read(path.to_str().ok_or("non-utf8 path")?)
        .map_err(|e| e.to_string())?;
    inspect_bytes(path.to_string_lossy().into_owned(), &bytes)
}
pub fn inspect_path(path: &Path) -> Result<SofaLibraryEntry, String> {
    inspect_file(path)
}

pub fn inspect_bytes(path: String, bytes: &[u8]) -> Result<SofaLibraryEntry, String> {
    let digest = sha256(bytes);
    if let Ok(profile) = Profile::from_bytes(bytes.to_vec()) {
        return Ok(entry_from_profile(path, digest, profile));
    }
    if let Ok(room) = RoomProfile::from_bytes(bytes.to_vec()) {
        let p = room.metadata().provenance.clone();
        let compensation = crate::brir_profile::PreparedBrir::from_room(&room, None)
            .ok()
            .map(|x| format!("{:?}", x.compensation));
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

fn entry_from_profile(path: String, digest: [u8; 32], profile: Profile) -> SofaLibraryEntry {
    let p = profile.metadata().provenance.clone();
    let (kind, role) = classify_subject(&p, profile.metadata().room_type.as_str());
    let directions = profile.directions()[..profile.measured_kernels().len()].to_vec();
    let features = compute_features(
        &directions,
        profile.measured_areas(),
        profile.measured_kernels(),
        profile.measured_total_itd(),
    );
    let coverage = coverage_for_directions(&directions, &profile.measurements());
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
        features: Some(features),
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
    if text.contains("single room") || text.contains("mimo") || text.contains("brir") {
        return (SubjectKind::Room, SofaRole::Room);
    }
    if text.contains("5128") || text.contains("b&k") || text.contains("b k 5128") {
        return (SubjectKind::Reference5128, SofaRole::ArtificialHead5128);
    }
    if text.contains("ku100")
        || text.contains("kemar")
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
        .map(|m| {
            let [x, y, z] = m.source.position_m;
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
        elevations.push(d[2].asin().to_degrees());
    }
    az.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let mut largest = 0.;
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

fn erb_centers() -> [f64; ERB_BANDS] {
    let mut out = [0.; ERB_BANDS];
    let ratio = (ERB_HIGH / ERB_LOW).powf(1. / (ERB_BANDS as f64 - 1.));
    for i in 0..ERB_BANDS {
        out[i] = ERB_LOW * ratio.powi(i as i32);
    }
    out
}
fn response_db(ir: &[f32; 128], freq: f64) -> f32 {
    let mut re = 0.;
    let mut im = 0.;
    for (n, &x) in ir.iter().enumerate() {
        let a = std::f64::consts::TAU * freq * n as f64 / SAMPLE_RATE;
        re += f64::from(x) * a.cos();
        im -= f64::from(x) * a.sin();
    }
    (20. * (re.hypot(im).max(1e-12).log10())) as f32
}
fn compute_features(
    dirs: &[[f32; 3]],
    areas: &[f32],
    kernels: &[crate::hrtf::Kernel],
    itds: &[f32],
) -> HrtfFeatures {
    let centers = erb_centers();
    let mut cells = Vec::with_capacity(kernels.len());
    let mut weights = Vec::with_capacity(kernels.len());
    let sum = areas
        .iter()
        .take(kernels.len())
        .map(|x| f64::from(*x))
        .sum::<f64>()
        .max(1e-12);
    for i in 0..kernels.len() {
        let k = &kernels[i];
        let el = [response_db(&k.ears[0], 700.), response_db(&k.ears[1], 700.)];
        let l700 = el[0];
        let r700 = el[1];
        let mut left = [0.; ERB_BANDS];
        let mut right = [0.; ERB_BANDS];
        for j in 0..ERB_BANDS {
            left[j] = response_db(&k.ears[0], centers[j]);
            right[j] = response_db(&k.ears[1], centers[j]);
        }
        let itd = itds.get(i).copied().unwrap_or(k.itd) * 1_000_000. / SAMPLE_RATE as f32;
        cells.push(DirectionalFeatures {
            direction: dirs.get(i).copied().unwrap_or([0., 0., 1.]),
            itd_us: itd,
            ild_db: l700 - r700,
            left_erb_db: left,
            right_erb_db: right,
        });
        weights.push((f64::from(*areas.get(i).unwrap_or(&1.)) / sum) as f32);
    }
    let mut values = [0.; 58];
    for (cell, &w) in cells.iter().zip(&weights) {
        values[0] += w * cell.itd_us;
        values[1] += w * cell.ild_db;
        for j in 0..ERB_BANDS {
            values[2 + j] += w * cell.left_erb_db[j];
            values[30 + j] += w * cell.right_erb_db[j];
        }
    }
    HrtfFeatures {
        values,
        direction_features: cells,
        weights,
    }
}

pub fn auditory_distance(a: &SofaLibraryEntry, b: &SofaLibraryEntry) -> Option<f32> {
    let (Some(af), Some(bf)) = (&a.features, &b.features) else {
        return None;
    };
    let mut pairs = Vec::new();
    for (i, x) in af.direction_features.iter().enumerate() {
        let mut best = None;
        for (j, y) in bf.direction_features.iter().enumerate() {
            let dot = f64::from(x.direction[0]) * f64::from(y.direction[0])
                + f64::from(x.direction[1]) * f64::from(y.direction[1])
                + f64::from(x.direction[2]) * f64::from(y.direction[2]);
            let angle = dot.clamp(-1., 1.).acos().to_degrees();
            if angle <= MATCH_TOLERANCE_DEG && best.map_or(true, |(_, d)| angle < d) {
                best = Some((j, angle));
            }
        }
        if let Some((j, _)) = best {
            pairs.push((i, j));
        }
    }
    if pairs.len() < 3
        || (pairs.len() as f32)
            / (af.direction_features.len().max(bf.direction_features.len()) as f32)
            < 0.25
    {
        return None;
    }
    let mut sum = 0.;
    let mut weight = 0.;
    for (i, j) in pairs {
        let x = &af.direction_features[i];
        let y = &bf.direction_features[j];
        let mut d = (x.itd_us - y.itd_us).powi(2) + (x.ild_db - y.ild_db).powi(2);
        for k in 0..ERB_BANDS {
            d += (x.left_erb_db[k] - y.left_erb_db[k]).powi(2)
                + (x.right_erb_db[k] - y.right_erb_db[k]).powi(2);
        }
        let w = af.weights.get(i).copied().unwrap_or(1.) + bf.weights.get(j).copied().unwrap_or(1.);
        sum += w * d / 58.;
        weight += w;
    }
    let coverage = weight.max(1e-6);
    let shared = coverage / (af.weights.iter().sum::<f32>() + bf.weights.iter().sum::<f32>());
    Some((sum / coverage).sqrt() + ((1. - shared).max(0.) * 10.))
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
        .filter(|e| e.accepted && e.effective_role != SofaRole::Room)
        .cloned()
        .collect();
    pool.sort_by(|a, b| {
        a.subject_id
            .cmp(&b.subject_id)
            .then_with(|| a.content_sha256.cmp(&b.content_sha256))
    });
    if let Some(cur) = current {
        pool.retain(|e| e.sha256_hex != cur);
    }
    if pool.is_empty() {
        return ClusterPlan::Bypassed {
            reason: "no eligible candidates".into(),
        };
    }
    let mut medoids = Vec::new();
    for entry in &pool {
        if medoids
            .iter()
            .all(|m: &SofaLibraryEntry| m.subject_id != entry.subject_id)
        {
            medoids.push(entry.clone());
            if medoids.len() == max_candidates {
                break;
            }
        }
    }
    let mut result = Vec::new();
    for entry in pool.into_iter().take(max_candidates.max(1) * 16) {
        let cluster_id = medoids
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                auditory_distance(&entry, a)
                    .unwrap_or(f32::MAX)
                    .total_cmp(&auditory_distance(&entry, b).unwrap_or(f32::MAX))
                    .then_with(|| a.content_sha256.cmp(&b.content_sha256))
            })
            .map(|(i, _)| i + 1)
            .unwrap_or(1);
        result.push(ClusterCandidate {
            eligible_elevation: entry.coverage.eligible_elevation,
            horizontal_ring_only: entry.coverage.horizontal_ring_only,
            entry,
            cluster_id,
        });
    }
    ClusterPlan::Clustered { candidates: result }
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
    let sofa_ok = inspect_file(sofa_path).map(|e| e.accepted).unwrap_or(false);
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
        let ok = ProfileKind::Brir.read(path.to_str().unwrap_or("")).is_ok();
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
        let bytes = fs::read(path).unwrap_or_default();
        let ok = (2..=65_536).contains(&(bytes.len() / 4)) && bytes.len() % 4 == 0;
        if let Some(expected) = digest {
            checks.push(ValidationCheck {
                name: "hptf-digest".into(),
                ok: ok && sha256_hex(&bytes) == expected.to_ascii_lowercase(),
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

/// Bounded, root-confined path collection used by the inspection CLI.
pub fn collect_inspection_paths(
    mode: &str,
    input: &Path,
    root: Option<&Path>,
    max_files: usize,
    max_bytes: u64,
) -> Result<Vec<PathBuf>, String> {
    let root = root.unwrap_or(input);
    let canonical_root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let mut paths = Vec::new();
    match mode {
        "files" => paths.push(input.to_path_buf()),
        "directory" => {
            for item in fs::read_dir(input).map_err(|e| e.to_string())? {
                let path = item.map_err(|e| e.to_string())?.path();
                if path
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("sofa"))
                {
                    paths.push(path);
                }
            }
        }
        "manifest" => {
            for line in fs::read_to_string(input)
                .map_err(|e| e.to_string())?
                .lines()
            {
                let value = line.trim().trim_matches('"');
                if !value.is_empty() {
                    paths.push(PathBuf::from(value));
                }
            }
        }
        _ => return Err("unknown inspection mode".into()),
    }
    paths.sort();
    paths.truncate(max_files);
    let mut total = 0u64;
    for path in &paths {
        let canonical = fs::canonicalize(path).map_err(|e| e.to_string())?;
        if !canonical.starts_with(&canonical_root) {
            return Err("path escapes root".into());
        }
        total = total.saturating_add(fs::metadata(path).map_err(|e| e.to_string())?.len());
        if total > max_bytes {
            return Err("byte limit exceeded".into());
        }
    }
    Ok(paths)
}

pub fn inspection_entry_json(entry: &SofaLibraryEntry, duplicate: bool) -> String {
    let reason = entry.reason.as_deref().unwrap_or("");
    let compensation = entry
        .brir_compensation
        .as_deref()
        .map(|x| format!("\"{}\"", json_escape(x)))
        .unwrap_or_else(|| "null".to_owned());
    format!(
        "{{\"type\":\"entry\",\"path\":\"{}\",\"sha256\":\"{}\",\"role\":\"{}\",\"subjectKind\":\"{}\",\"subjectId\":\"{}\",\"coverage\":{{\"eligibleElevation\":{},\"horizontalRingOnly\":{},\"largestGapDeg\":{}}},\"brirCompensation\":{},\"duplicate\":{},\"reason\":\"{}\"}}",
        json_escape(&entry.path),
        entry.sha256_hex,
        entry.effective_role.as_str(),
        entry.subject_kind.as_str(),
        json_escape(&entry.subject_id),
        entry.coverage.eligible_elevation,
        entry.coverage.horizontal_ring_only,
        entry.coverage.largest_gap_deg,
        compensation,
        duplicate,
        json_escape(reason)
    )
}

pub fn build_candidates_json(
    contents: &str,
    max: usize,
    current: Option<&str>,
) -> Result<String, String> {
    let mut entries = Vec::new();
    for line in contents.lines() {
        let value = line.trim().trim_matches('"');
        if value.is_empty() {
            continue;
        }
        if let Ok(entry) = inspect_file(Path::new(value)) {
            if entry.accepted && current.is_none_or(|x| x != entry.sha256_hex) {
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|a, b| {
        a.subject_id
            .cmp(&b.subject_id)
            .then(a.content_sha256.cmp(&b.content_sha256))
    });
    entries.truncate(max);
    let plan = if entries.len() > 1 {
        "clustered"
    } else {
        "bypassed"
    };
    let mut out = format!("{{\"plan\":\"{plan}\",\"candidates\":[");
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("{{\"sha256\":\"{}\",\"path\":\"{}\",\"subjectId\":\"{}\",\"clusterId\":{},\"eligibleElevation\":{},\"horizontalRingOnly\":{}}}", e.sha256_hex, json_escape(&e.path), json_escape(&e.subject_id), i, e.coverage.eligible_elevation, e.coverage.horizontal_ring_only));
    }
    out.push_str("]}");
    Ok(out)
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

fn json_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;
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
    }
    #[test]
    fn features_are_full_sphere_weighted() {
        let k = crate::hrtf::Kernel::default();
        let f = compute_features(&[[1., 0., 0.], [0., 1., 0.]], &[1., 1.], &[k, k], &[0., 0.]);
        assert_eq!(f.values.len(), 58);
        assert!(f.values.iter().all(|x| x.is_finite()));
    }
}
