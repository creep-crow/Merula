# Merula Next-Generation Binaural Engine — Phase 0 Foundation Handoff

> **Target Repository**: `creep-crow/Merula` (`HEAD = 7643ac6`, Apache-2.0, forked from `BestGreed/NativeSpatialPipe`)
> **Workspace Path**: `d:\merula`
> **Handoff Date**: 2026-12-27
> **Audience**: Coding agent implementing Phase 0 ("打地基" — crate scaffolding, `SceneIngest` seam extraction, `Backend::Binaural` plumbing, schema/Zig/UI unlocking, and deterministic offline contract tests).
> **Companion Workspace Docs**: [RESEARCH-REPORT.md](./RESEARCH-REPORT.md) · [ARCHITECTURE.md](./ARCHITECTURE.md) · [STITCH-LOOP-GUIDE.md](./STITCH-LOOP-GUIDE.md)
> **Dedicated Stitch Workspace**: `4d0ccbd6-7588-4d62-97b1-4ef01c1df141` (`merula`, sole repo `creep-crow/Merula`) · Priority Group `9975666b-e744-4b7b-8526-f13bd836d3de` (`Binaural Spatial Engine`) · Master Skill `merula-binaural-architecture`

---

## 1. Executive Handoff Brief & Phased Sequencing

### 1.1 Product Mandate (User-Confirmed)
Build a **Flagship 3-Mode Equal-Loudness Binaural Rendering Engine** for Windows x64 inside Merula:

1. **Mode 1 — `ReferenceCrossfeed`**: Ultra-transparent, zero-room-IR psychoacoustic crossfeed (CanOpener-grade mix-translation reference, zero comb-filtering coloration).
2. **Mode 2 — `DynamicHybridSpatial`**: Flagship real-time hybrid spatial renderer exploiting Merula's native Windows Spatial Audio 3D object stream (up to 160 / 64 compact dynamic objects with unquantized `[f64; 3]` XYZ coordinates + 12-ch 7.1.4 / 17-ch 8.1.4.4 beds + discrete LFE):
   - **Path A (Direct Foreground Objects)**: Top-$K$ dynamic/near-field/dialogue/transient objects rendered directly with continuous head-width-scalable pure ITD (fractional delay, `< 20 µs` accuracy down to `31.5 Hz`), minimum-phase Diffuse-Field-Equalized (`DTF = HRTF / CTF`) HRIR interpolation, and low-order parametric Near-Field Distance Variation Function (DVF, Spagnol 2017) for $d < 1.0\text{ m}$.
   - **Path B (Bed + Diffuse / Overflow HOA Bus)**: Static beds and far-field/overflow objects smoothly encoded into a 3OA/4OA AmbiX (`ACN`/`SN3D`) bus with SH-domain 3DoF rotation and pure-Rust **MagLS / BiMagLS + Diffuse-Field Covariance Constraint** decoding (preserving binaural phase down to `31.5 Hz`; **zero LF mono-summing**).
   - **Path C (3-Track Decoupled Externalization & Room Engine)**: Direct-sound protection ($\ge 1\text{ ERB}$ spectral detail + frontal DRR protection), 1st-order physical **Scattering Delay Network (SDN)** binaural (non-diotic) early reflections (`0–50 ms`), and 4–8 delay-line colorless **FDN / Velvet Noise (DVN)** late reverberation (`> 50 ms`) matched to natural diffuse-field $\mathrm{IC}(f) \approx \operatorname{sinc}(2\pi f d_{\text{ear}}/c)$ and real-room RDE parameters.
   - **Discrete LFE Bypass**: Independent `.1` LFE bypasses spatialization and directional early reflections with configurable low-frequency pass gain.
3. **Mode 3 — `MeasuredControlRoomBrir`**: Personal/studio measured multichannel BRIR playback (Impulcifer / Smyth-class WAV or SOFA `SingleRoomMIMOSRIR` / binaural IR bank) with RT60/mixing-time trim and optional head-tracked switching/interpolation.

All three modes are **BS.1770-5 equal-loudness matched** for instant zero-click A/B auditioning, run inside a **pure Apache-2.0 Rust crate** `modules/binaural-renderer` (package `nsp-binaural`) wired as first-class `Backend::Binaural` in `modules/croksor`, and feed directly into Merula's existing `output_processing::Processor` (2-ch minimum-phase HpTF parametric EQ + zero-latency 65,536-tap UPOLS FIR convolution + 4× true-peak lookahead limiter) across **both WASAPI Exclusive (`128` frames = `2.67 ms` @ `48 kHz`) and ASIO 2-ch headphone DACs**.

> **Explicit Scope Rule on `aom-roar` OBR**: Upstream `AOMediaCodec/roar` (pinned at `b3051102efaab6a7c44399c9bc9f986a0f822a22`) contains `OutputLayout::Binaural` / `ObrImpl`, which forces all objects into fixed 3OA (`f_alias = 1872 Hz`), has no `.sofa` loading, no dynamic room/SDN/FDN, no DVF, and no HpTF. Keep `aom-roar` OBR strictly as an optional offline comparison benchmark only — **never** build Merula's flagship binaural renderer on top of `ObrImpl`.

### 1.2 Phased Delivery Roadmap (`0 -> 1 -> 2 -> 3`)

| Phase | Primary domain Loop | Scope & Deliverables | Hard Exit Gate |
|---|---|---|---|
| **Phase 0 (This Handoff — "打地基")** | Loops 1–3 review, Loop 4 gates | 1. Create `modules/binaural-renderer` (`nsp-binaural`, Rust Edition 2024, Apache-2.0) with all public types, traits, `AtomicHeadPoseSlot`, SADIE II Apache-2.0 loader / synthetic test-HRIR fallback, minimal functional Reference Crossfeed + Direct-Object ITD/MinPhase + 3OA MagLS stub + LFE bypass + `metrics.rs`.<br>2. Extract `SceneIngest` / `DecodedBlock` from `modules/croksor/src/packet.rs` without altering any ROAR/LIRA/LSAC bit-for-bit behavior.<br>3. Add `Backend::Binaural` in `modules/croksor/src/render/backend.rs`, lock-free `BinauralLiveControl` + `HeadPoseSlot`, and additive C ABI exports in `abi-exports.json`.<br>4. Unlock 2-ch stereo `outputProcessing` + UPOLS convolution + `"binaural"` renderer in `playback.schema.json`, `modules/zig-scheduler/`, and `modules/visualization-frontend/` across WASAPI & ASIO.<br>5. Wire `-Suite Binaural` into `Prepare-Windows.ps1`, `Lint-Windows.ps1`, `Build-Product.ps1`, `Test-Candidate.ps1`, and implement the full Section 4 offline contract test suite. | Loop 4 reports `PASS` only when all Phase 0 offline contract tests PASS, all existing Merula tests remain green, `Lint-Windows.ps1` and `Verify-Candidate.py` report 0 errors, and every cross-layer handoff is evidenced. |
| **Phase 1 (Core Spatial & Localization Mastery)** | Loop 1 `zpm0_WtiI6Y` | Full Path A (SUpDEq / MC-TA offline upsampler, barycentric spherical interpolation, Spagnol near-field DVF, head-width ITD scaling), full Path B (3OA/4OA BiMagLS + covariance-constraint decoder + SH-domain 3DoF rotation + smooth Path A↔B handoff), full AES69 SOFA 2.1 `SimpleFreeFieldHRIR` + `DTF = HRTF / CTF` orthogonal decomposition. | Loop 1 supplies the quantitative evidence. Loop 4 must report `PASS` for ITD `< 20 µs` across `31.5–1500 Hz`, zero comb-notch on motion sweep, DFEQ 2–4 kHz bound, zero LFE bleed, and downstream handoffs. |
| **Phase 2 (Externalization, Room Alignment & Head Tracking)** | Loop 2 `HqZTNO6vfrA` | Full Path C (1st-order physical SDN early reflections `0–50 ms` + 4–8 line colorless FDN/DVN late tail `> 50 ms`, natural diffuse `IC(f) ≈ sinc`, RDE real-room parameter alignment, Mode 3 Impulcifer/SOFA BRIR engine), 400 Hz lock-free head-tracker bridge (USB-CDC/MIDI IMU, OSC, OpenTrack), Windows dual-spatialization conflict detector (Windows Sonic / Dolby Access check). | Loop 2 supplies the quantitative evidence. Loop 4 must report `PASS` for non-diotic early reflections, smooth Schroeder EDC across `t_m`, `< 10 ms` motion-to-sound latency budget, zero audio-thread locks/drops, and the Loop 3 consumer handoff. |
| **Phase 3 (Personalization, Robust HpTF & Observatory UX)** | Loop 3 `RKawVBD_8hk` | L0/L1 orthogonal HpTF calibration suite (AutoEq MIT catalog + B&K 5128 ↔ GRAS 45CA tilt + `DFMod`/Harman shelf + 1–8 kHz sweep self-cal + L1 5-reseat $\mu + k\sigma$ regularized minimum-phase inverse FIR via UPOLS), 2-min perceptual A/B HRTF selection wizard (SADIE II + optional HUTUBS), Observatory 3D head-pose + Binaspect ITD/ILD/IC/SE live diagnostics. | Loop 3 supplies the quantitative evidence. Loop 4 must report `PASS` for zero pre-echo min-phase HpTF, `<= 6 dB` narrow-dip cap, `> 10 kHz` smoothing, EN/ZH i18n, WCAG 2.2 AA contrast, 2-channel output compatibility, and release handoffs. |

### 1.3 Strict Phase 0 Guardrails (MUST / MUST NOT)

- **Phase 0 MUST**:
  - Keep **100% backwards compatibility** with every existing `roar`/`olr`, `lira`, `lsac`, `dtsxHtCompact`, `wasapiUpmix`, `asio`, `aoip`, and legacy `notebookFilterFile` profile and test fixture.
  - Keep the audio render thread and output writer thread **strictly zero heap allocation, zero deallocation, zero mutex locks, zero file/network I/O, and zero panics**.
  - Maintain **100% Apache-2.0 license cleanliness** in `modules/binaural-renderer` and `modules/croksor`.
  - Keep `docs/core-source-manifest.json` updated (LF-normalized SHA-256) for every added/modified tracked file before committing.
- **Phase 0 MUST NOT**:
  - **NEVER** modify vendored exclusion trees (`modules/inferno-windows/`, `modules/media-foundation/decoder/vendor/`, `modules/audio-backends/third_party/`, `modules/freesurround/vendor/`).
  - **NEVER** modify or strip whitespace/line-endings in any `.patch` file under `modules/croksor/patches/`.
  - **NEVER** add neural/ML inference to the real-time audio thread (any future SPARO/NIIRF upsampling is strictly offline/load-time LUT baking on a control thread).
  - **NEVER** play audio through a user's physical speakers/headphones or modify Windows audio defaults/drivers during automated tests.
  - **NEVER** commit raw `.wav`, `.f32`, `.dll`, `.exe`, or `.pdb` files into git (`tools/ci/Verify-Candidate.py:41-55` explicitly rejects those extensions!). Generate all test signals and synthetic IRs procedurally in Rust unit/integration tests.
  - **NEVER** apply LF mono-summing below `120–200 Hz` on spatialized objects/HOA, or bundle any blacklisted dataset/crate (Section 2.3).

### 1.4 Alignment with Dedicated Merula Stitch Workspace (`4d0ccbd6-7588-4d62-97b1-4ef01c1df141`)
All binaural research & review loops live in the dedicated single-repo Stitch workspace **`4d0ccbd6-7588-4d62-97b1-4ef01c1df141`** (`merula`, sole repo `creep-crow/Merula`), Priority Group **`9975666b-e744-4b7b-8526-f13bd836d3de`** (`Binaural Spatial Engine`), governed by Master Skill **`merula-binaural-architecture`** (full definitions and CLI commands in [STITCH-LOOP-GUIDE.md](./STITCH-LOOP-GUIDE.md)):
- **Loop 1 — `zpm0_WtiI6Y` (`Hybrid Binaural Spatial Rendering & Localization Accuracy`)** → primary in Phase 1. Audits `SceneIngest`, `SceneFrame`, core SOFA/`Data.Delay`, Path A/B, DTF/ITD, HOA, and LFE evidence. It hands off canonical spatial contracts and fixtures.
- **Loop 2 — `HqZTNO6vfrA` (`Dynamic Externalization, Room Alignment & Low-Latency Head Tracking`)** → primary in Phase 2. Audits Path C, three modes, room alignment, head-tracker transport, latency, and OS conflict detection. It hands off room, mode, pose, and externalization evidence.
- **Loop 3 — `RKawVBD_8hk` (`HRTF Personalization, Robust HpTF Calibration & Binaural UX`)** → primary in Phase 3. Audits HpTF, profile import, 2-channel calibration, and Observatory diagnostics. It consumes core SOFA and room/pose contracts and hands off calibration and UX evidence.
- **Loop 4 — `IVUmqCctgM0` (`Cross-Layer Binaural Integration and Phase-Gate Readiness`)** → gates Phase 0–3. It checks evidence, compatibility, licensing, source-manifest coverage, and unresolved handoffs. It does not replace any domain Loop or implement its changes.
- **Sibling Starter Loops in `4d0ccbd6-7588-4d62-97b1-4ef01c1df141` (Non-Overlap Handoffs)**: hot-loop speed-only tuning → `nglBG4B3Nzw` (*Optimize System Performance*); generic non-binaural UX → `YJrLfbb2W0k` (*Maintain Product Excellence*); CI/CD guardrails → `iJjwPfunopU` (*Strengthen CI/CD Best Practices*); application security → `MQx8vG4FG1E` (*Harden Application Security*); generic dead-code/cleanup → `81nxX-ifaYY` (*Improve Code Health*). Do **not** bind `.stitch.json` / `.stitch/` in `d:\merula`; pass `-w 4d0ccbd6-7588-4d62-97b1-4ef01c1df141` explicitly on `& stitch.cmd`.

---

## 2. New Apache-2.0 Crate Blueprint (`modules/binaural-renderer`)

### 2.1 Directory & Module Layout
Create `modules/binaural-renderer/` as a standalone Rust library crate (mirroring `modules/lsac-adapter/`):

```text
modules/binaural-renderer/
├── Cargo.toml                 # package name = "nsp-binaural", version = "0.1.0", edition = "2024", license = "Apache-2.0"
├── Cargo.lock                 # committed lockfile for --locked --offline CI builds
├── README.md                  # architecture, DSP invariants, license provenance, offline test commands
├── src/
│   ├── lib.rs                 # BinauralEngine, BinauralConfig, BinauralMode, BinauralError, live-control handles
│   ├── scene.rs               # SceneFrame, ObjectSlice, BedSlice, BedChannel, CoordSystem (ISpatialAudioClient -> spherical)
│   ├── pose.rs                # HeadPose, Quaternion (z-x-y / right-handed), AtomicHeadPoseSlot (lock-free 400 Hz double-seqlock)
│   ├── sofa.rs                # AES69 SOFA 2.1 reader facade (sofar / pure-Rust HDF5 subset) + validation + error taxonomy
│   ├── hrtf.rs                # HrtfProvider trait, DTF=HRTF/CTF decomposition, min-phase Hilbert split, pure ITD + head-width scaling
│   ├── direct_path.rs         # Path A: Top-K object selector, fractional-delay ITD (Lagrange/Thiran), barycentric HRIR, NearFieldDvf
│   ├── hoa_bus.rs             # Path B: 3OA/4OA AmbiX (ACN/SN3D) encoder, SH 3DoF rotation, MagLS/BiMagLS + covariance decoder
│   ├── room.rs                # Path C: RoomReverbEngine trait, 1st-order SDN early reflections (0-50ms), 4-8 line FDN/DVN, Mode 3 BRIR
│   ├── crossfeed.rs           # Mode 1: ReferenceCrossfeed (zero-room-IR psychoacoustic ILD/ITD shelf + low-shelf compensation)
│   ├── hptf.rs                # Orthogonal HpTF calibration helpers: min-phase Hilbert inversion (>=8x FFT), >10 kHz smoothing, <=6 dB cap
│   └── metrics.rs             # Offline verification & telemetry helpers: ITD xcorr, ILD, IC(f), DFEQ error, BS.1770-5 LUFS, 4x True Peak
└── tests/
    ├── phase0_contracts.rs    # Mandatory Section 4 contract suite (zero-alloc, impulse, ITD, LFE, sweep, IC, min-phase, loudness)
    └── sofa_compliance.rs     # SOFA validation, finite bounds, DTF orthogonality, coordinate-frame round-trips
```

### 2.2 Concrete Rust Edition 2024 Type & Trait Contracts

All audio-path slices are **48 kHz planar `f32`** with fixed block length `N` (default `480` frames = `10 ms`; must support `1..=4096` frames with zero per-block allocations):

```rust
// modules/binaural-renderer/src/scene.rs
#![forbid(unsafe_code)] // Keep core DSP crate safe except explicitly isolated SIMD kernels if added in Phase 1+

pub const SAMPLE_RATE_HZ: u32 = 48_000;
pub const MAX_DYNAMIC_OBJECTS: usize = 160;
pub const MAX_BED_CHANNELS: usize = 17; // 7.1.4 (12ch) today; 8.1.4.4 (17ch) Windows 11 22621+ forward-compatible

/// Windows Spatial Audio static bed channel identity (matches Croksor BED_TYPES bitmasks).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BedChannel {
    FrontLeft = 2,
    FrontRight = 4,
    FrontCenter = 8,
    LowFrequency = 16,      // Discrete LFE — MUST NEVER be spatialized or fed to directional reflections
    SideLeft = 32,
    SideRight = 64,
    BackLeft = 128,
    BackRight = 256,
    TopFrontLeft = 512,
    TopFrontRight = 1024,
    TopBackLeft = 2048,
    TopBackRight = 4096,
    // Extended Windows 11 8.1.4.4 masks (reserved for future native capture expansion):
    FrontLeftOfCenter = 8192,
    FrontRightOfCenter = 16384,
    BackCenter = 32768,
    TopCenter = 65536,
    BottomFrontLeft = 131072,
}

/// Borrowed planar view of one active dynamic 3D object for the current block.
/// Coordinates retain raw Windows ISpatialAudioClient axes [x_right, y_up, z_back] in meters
/// (preserving radius and negative elevation; converted inside `binaural-renderer`).
#[derive(Clone, Copy, Debug)]
pub struct ObjectSlice<'a> {
    pub slot_id: u32,
    pub generation: u64,
    pub raw_xyz_m: [f64; 3], // Raw source axes before any speaker-layout squashing
    pub gain: f32,           // Already finite-checked; applied according to SceneFrame::gain_applied
    pub pcm: &'a [f32],      // Exactly `frames` finite f32 samples
}

/// Borrowed planar view of one static bed channel (including LFE).
#[derive(Clone, Copy, Debug)]
pub struct BedSlice<'a> {
    pub channel: BedChannel,
    pub pcm: &'a [f32],      // Exactly `frames` finite f32 samples
}

/// Renderer-agnostic decoded block handed from Croksor `SceneIngest` to `Backend::Binaural`.
pub struct SceneFrame<'a> {
    pub seq: u64,
    pub frames: usize,
    pub discontinuity: bool,         // Full sequence gap or all-lane source-lease discontinuity
    pub objects: &'a [ObjectSlice<'a>],
    pub beds: &'a [BedSlice<'a>],
    pub lfe: Option<&'a [f32]>,      // Isolated discrete LFE (also excluded from `beds` spatial routing)
}
```

```rust
// modules/binaural-renderer/src/pose.rs
use std::sync::atomic::{AtomicU64, Ordering};

/// Listener head orientation & optional 6DoF offset in world space (right-handed, unit quaternion).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadPose {
    pub quat_xyzw: [f32; 4], // Identity = [0.0, 0.0, 0.0, 1.0]
    pub pos_xyz_m: [f32; 3], // [0.0; 3] for pure 3DoF
    pub timestamp_ns: u64,   // QPC nanoseconds from tracker producer
    pub flags: u32,          // bit 0 = tracking active, bit 1 = 6DoF pos valid, bit 2 = recenter pulse
}

impl Default for HeadPose {
    fn default() -> Self {
        Self {
            quat_xyzw: [0.0, 0.0, 0.0, 1.0],
            pos_xyz_m: [0.0; 3],
            timestamp_ns: 0,
            flags: 0,
        }
    }
}

/// Wait-free single-producer / single-consumer (seqlock or triple-slot) atomic head-pose handoff
/// supporting >= 400 Hz IMU updates with zero audio-thread mutexes or heap allocations.
pub struct AtomicHeadPoseSlot {
    // Implementation: 3 preallocated HeadPose buffers + packed AtomicU64 index/epoch (wait-free triple-buffer)
    // Writer calls `publish(pose)`; audio thread calls `load() -> HeadPose` in O(1) bounded instructions.
    slots: [std::cell::UnsafeCell<HeadPose>; 3],
    state: AtomicU64,
}
// SAFETY: Single writer (control/tracker thread) + single reader (render worker) synchronized via Acquire/Release state swaps.
unsafe impl Sync for AtomicHeadPoseSlot {}
```

```rust
// modules/binaural-renderer/src/lib.rs
use std::sync::Arc;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinauralMode {
    ReferenceCrossfeed = 0,
    DynamicHybridSpatial = 1,
    MeasuredControlRoomBrir = 2,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CrossfeedConfig {
    pub angle_deg: f32,           // Virtual stereo speaker half-angle, default 30.0 (15..45 deg)
    pub feed_db: f32,             // Crossfeed amount, default -4.5 dB (-12..0 dB)
    pub lowpass_hz: f32,          // Head-shadow LPF cutoff, default 700.0 Hz (400..1500 Hz)
    pub itd_us: f32,              // Interaural crossfeed delay, default 220.0 us (0..400 us)
}

#[derive(Clone, Debug, PartialEq)]
pub struct HybridSpatialConfig {
    pub max_direct_objects: usize, // Path A Top-K budget (default 16, range 0..=64)
    pub hoa_order: u8,             // Path B AmbiX order: 3 (16ch) or 4 (25ch); default 3
    pub head_radius_m: f32,        // ITD spherical-head scaling radius, default 0.0875 m (0.070..0.110 m)
    pub near_field_dvf: bool,      // Spagnol DVF active for d < 1.0 m (default true)
    pub externalization: f32,      // 0.0 (anechoic DTF) .. 1.0 (full RDE-aligned room); default 0.65
    pub rt60_mid_s: f32,           // Target room RT60 at 1 kHz, default 0.28 s (0.10..0.80 s)
    pub room_dims_m: [f32; 3],     // Virtual/real-aligned room [W, D, H] in meters, default [4.2, 5.0, 2.8]
    pub drr_front_protect_db: f32, // Frontal speech DRR guard (arXiv:2612.06005), default +3.0 dB
    pub lfe_gain_db: f32,          // Discrete LFE bypass gain, default 0.0 dB (-24..+10 dB)
    pub sofa_path: Option<String>, // None => built-in Apache-2.0 SADIE II default profile
}

#[derive(Clone, Debug, PartialEq)]
pub struct BrirConfig {
    pub brir_path: Option<String>, // Multichannel WAV (Impulcifer) or SOFA SingleRoomMIMOSRIR
    pub decay_trim_s: Option<f32>, // Optional RT60 window trim
    pub lfe_gain_db: f32,          // Discrete LFE pass gain
}

#[derive(Clone, Debug, PartialEq)]
pub struct BinauralConfig {
    pub sample_rate: u32,          // Must be 48_000 in Phase 0
    pub block_frames: usize,       // Default 480 (1..=4096)
    pub mode: BinauralMode,
    pub equal_loudness_match: bool,// Equalize BS.1770-5 reference gain across all 3 modes (default true)
    pub crossfeed: CrossfeedConfig,
    pub hybrid: HybridSpatialConfig,
    pub brir: BrirConfig,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BinauralMetrics {
    pub active_direct_objects: u32,
    pub overflow_hoa_objects: u32,
    pub active_bed_channels: u32,
    pub head_pose_age_us: u64,
    pub mode_xfade_active: bool,
    pub measured_itd_us_front: f32,
    pub measured_ild_db: f32,
    pub measured_ic: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinauralError {
    InvalidConfig(String),
    InvalidFrameLength { expected: usize, got: usize },
    NonFiniteInput,
    SofaLoadFailed(String),
    BrirLoadFailed(String),
}

/// Control-thread prepared HRTF dataset (DTF-equalized, minimum-phase HRIR + pure ITD table).
pub trait HrtfProvider: Send + Sync {
    fn sample_rate(&self) -> u32;
    fn min_phase_taps(&self) -> usize;
    /// Populate `out_l`, `out_r` (length == `min_phase_taps()`) and return pure ITD in seconds (+ = right delayed).
    /// MUST be zero-allocation, lock-free, and deterministic on the audio thread.
    fn lookup_dtf_min_phase(
        &self,
        azimuth_rad: f32,
        elevation_rad: f32,
        head_radius_m: f32,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> f32;
    /// Precomputed MagLS/BiMagLS decoding matrix for HOA order `order` (returns None if unsupported).
    fn magls_decoder_matrix(&self, order: u8) -> Option<&[f32]>;
}

/// Parametric near-field Distance Variation Function (Spagnol 2017 low-order IIR shelf).
pub trait NearFieldDvf: Send {
    fn reset(&mut self);
    fn process_inplace(&mut self, distance_m: f32, azimuth_rad: f32, left: &mut [f32], right: &mut [f32]);
}

/// Path C decoupled early-reflection (SDN) + diffuse late-reverb (FDN/DVN) engine.
pub trait RoomReverbEngine: Send {
    fn reset(&mut self);
    fn tail_frames(&self) -> usize;
    fn process_add(
        &mut self,
        scene: &SceneFrame<'_>,
        pose: &HeadPose,
        out_l: &mut [f32],
        out_r: &mut [f32],
    );
}

pub struct BinauralEngine {
    // Owns preallocated scratch buffers, Path A/B/C state, Mode 1 crossfeed,
    // click-free mode crossfade state (XFADE_FRAMES = 256), and Arc<AtomicHeadPoseSlot>.
    // ...
}

impl BinauralEngine {
    pub fn new(config: BinauralConfig, pose_slot: Arc<AtomicHeadPoseSlot>) -> Result<Self, BinauralError> { /* ... */ }
    pub fn reset(&mut self) { /* clears all filter/FDL/delay/SDN/FDN histories without allocation */ }
    pub fn tail_frames(&self) -> usize { /* active mode tail frames for clean EOF drain */ }
    pub fn metrics(&self) -> BinauralMetrics { /* lock-free snapshot */ }

    /// Real-time audio thread entrypoint.
    /// Contract: ZERO heap allocation, ZERO locks, ZERO I/O, ZERO panics; rejects non-finite input.
    /// `out_l.len() == scene.frames && out_r.len() == scene.frames`.
    pub fn process_block(
        &mut self,
        scene: &SceneFrame<'_>,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), BinauralError> { /* ... */ }
}
```

### 2.3 Apache-2.0 Dependency Policy & Strict Blacklist

**Allowed Dependencies & Datasets (Apache-2.0 / MIT / ISC / CC-BY-4.0)**:

| Crate / Asset | Exact Pin / Version | License | Role in `nsp-binaural` |
|---|---|---|---|
| `rustfft` | `=6.4.1` (already pinned in `croksor` & `lsac-adapter`) | MIT / Apache-2.0 | Complex FFT for Hilbert min-phase split & partitioned convolution |
| `realfft` | `=3.5.1` (optional Phase 0/1) | MIT / Apache-2.0 | Pure real-to-complex FFT (`N/2+1` half-spectrum) for Path A/B/C & metrics |
| `sofar` | `=0.4.2` (verify offline fetch in `Prepare-Windows.ps1`; or clean-room HDF5/SOFA loader) | MIT / Apache-2.0 | AES69 SOFA loading (check `Cargo.lock` transitive license audit before adding!) |
| `rubato` | `=5.1.1` (only if SOFA sample-rate conversion on control thread is needed) | MIT | Offline control-thread SOFA resampling (e.g. 44.1/96 kHz SOFA → 48 kHz) |
| **SADIE II (v2-2, 2024-06-18)** | D1 KU100 + H3–H20 human subset | **Apache-2.0** | **Primary default bundled / recommended HRTF set** (zero copyleft friction) |
| **HUTUBS (2019)** | 96-subject catalog | **CC BY 4.0** | Optional downloadable expansion for multi-human perceptual A/B selection (with attribution) |
| **AutoEq presets** | Parametric EQ database | **MIT** | L0 headphone compensation baseline (`<= 6 dB` narrow-dip cap + `> 10 kHz` 2-oct smoothing) |

> **Offline Cargo Rule**: `Lint-Windows.ps1` and `Test-Candidate.ps1` run with `--locked --offline`. Keep Phase 0 `modules/binaural-renderer/Cargo.toml` dependencies ultra-minimal — starting with **only `rustfft = "=6.4.1"`** (already cached by `croksor` and `lsac-adapter`!) guarantees zero new Cargo registry breakage in Phase 0, and add `realfft`/`sofar` only after running `cargo fetch --locked` and updating `Prepare-Windows.ps1` + `.github/workflows/windows-build.yml`.

**STRICT FORBIDDEN BLACKLIST (DO NOT LINK, VENDOR, OR BUNDLE)**:
- ❌ **SPARTA**, **IEM Plug-in Suite**, **SAM** — **GPL-3.0** (incompatible with Merula Apache-2.0 core).
- ❌ **SAF `saf_tracker` / `saf_hades` modules** and **FFTW** — **GPLv2 / GPL** (even though SAF core is ISC, never link GPL modules).
- ❌ **Mesh2HRTF** — **EUPL v1.2** copyleft.
- ❌ **3DTI Toolkit / OpenAL Soft** — **LGPL-3.0 / LGPL-2.0** (never statically link or copy code into Apache-2.0 crates; algorithm concepts only).
- ❌ **FABIAN HRTF dataset** — **CC-BY-NC-SA 4.0** (non-commercial restriction).
- ❌ **ARI (ÖAW) HRTF dataset** — **CC-BY-SA 4.0** (ShareAlike contagion on bundled lookup tables; user external `.sofa` load only).
- ❌ **SONICOM Extended dataset** — **UNARBITRATED LICENSE CONFLICT** (`arXiv:2507.05053` says MIT vs `ecosystem.sonicom.eu` says "All rights reserved"; **DO NOT BUNDLE**; user external `.sofa` load only).
- ❌ **KEMAR as default HRTF** (proven $r = 0.039$ near-chance median-plane elevation accuracy) and **consumer 72-photo photogrammetry BEM** (proven $r \to 0$, worse than a random human HRTF).

---

## 3. Exact File-by-File Integration Seam Map in `d:\merula`

### 3.1 Layer 1: `modules/croksor` (Rust Audio Core & C ABI)

| File & Exact Line Range | Current Behavior | Phase 0 Surgical Change |
|---|---|---|
| `modules/croksor/Cargo.toml:9-14` | Links `nsp-lsac-adapter = { path = "../lsac-adapter" }`, `rustfft = "=6.4.1"`, `aom-roar`. | Add `nsp-binaural = { path = "../binaural-renderer" }` right beside `nsp-lsac-adapter`. |
| `modules/croksor/src/lib.rs:6-37` | Declares `capture_input`, `compact_storage`, `convolution`, `output_processing`, `packet`, `unified_input`, etc. | Register `#[path = "input/scene_ingest.rs"] mod scene_ingest;` (shared decoded-scene front end). |
| `modules/croksor/src/packet.rs:530-1122` (`Engine::process_source_block`) | Currently mixes **two distinct responsibilities** inside ROAR `Engine`: (A) decoding `CaptureInput` packets across 16 unified/compact lanes, managing `CompactStorage`, `source_leases`, `State` generation lifecycles, `lane_discontinuity` 64-sample fades, 12-ch `bed` + `upmixed_bed` summation, and `object_tap` (`NSPO`) publication; and (B) feeding ROAR's `RoarRenderer` (`L849-1025`). | **Extract (A)** into `modules/croksor/src/input/scene_ingest.rs` (`SceneIngest::decode_sources(...) -> Result<DecodedBlock<'_>, String>`), exposing borrowed `nsp_binaural::scene::SceneFrame<'_>` (preserving raw `[f64; 3]` `State::position`, `Property::gain`, `ObjectSlice`, 12-ch `BedSlice`, and isolated `LFE` = `BED_TYPES[3]` = `16`). `Engine` continues calling `SceneIngest` with bit-identical ROAR output; `Backend::Binaural` consumes the exact same `SceneFrame` without duplicating slot/lease/fade/telemetry code! |
| `modules/croksor/src/render/backend.rs:58-299` (`enum Backend`) | Has `Roar(RoarMode)`, `Lira(Spatial, Mapping)`, `Lsac(Box<Backend>, nsp_lsac_adapter::Stage, ...)`. Note `RoarMode` has only `Olr(Engine)`. | Add 4th first-class variant:<br>`Binaural(SceneIngest, nsp_binaural::BinauralEngine, Vec<f32>, StageLaneState)`<br>• `layout()` returns `OutputLayout { id: "2.0", channels: 2 }` (L69-84).<br>• `process_into()` & `process_unified()` decode via `SceneIngest`, check `StageLaneState::should_reset` (L19-55), call `engine.process_block(&frame, out_l, out_r)`, interleave `[L, R]` into `output_pool::Block` (`out`), and return planar `[L..|R..]` for `NSPT` telemetry.<br>• `finish()` drains `engine.tail_frames()` zero blocks cleanly.<br>• `object_tap_truncation()`, `timing()`, and `mapping()` delegate cleanly to `SceneIngest`! |
| `modules/croksor/src/packet.rs:1352-1388` (`struct Pipeline`) & `L2286-2371` (`nsp_pipeline_set_native_pool_output_v2`) | Holds `live_dsp: Arc<Mutex<Option<Arc<LiveControl>>>>`, `live_conv`, `test_signal`, `hardware_volume_db`, and `notebook_post: bool` (which currently gates `Loudness` at L2326: `!p.notebook_post`). | • Add `live_binaural: Arc<Mutex<Option<Arc<BinauralLiveControl>>>>` and `head_pose: Arc<nsp_binaural::AtomicHeadPoseSlot>` on `Pipeline`.<br>• Allow `Loudness` (L2326) whenever `p.layout.channels == 2` (both `Lsac` AND `Binaural` stereo!), not only `p.notebook_post`.<br>• Add additive C ABI exports (leaving ALL existing exports untouched!):<br>  - `nsp_pipeline_create_binaural_unified_v1(...)` (or `nsp_pipeline_create_binaural_live`)<br>  - `nsp_pipeline_update_binaural_config(p, *const NativeBinauralConfig) -> i32`<br>  - `nsp_pipeline_set_head_pose(p, *const NativeHeadPose) -> i32` (wait-free atomic write, never locks!)<br>  - `nsp_pipeline_binaural_metrics(p, *mut NativeBinauralMetrics) -> i32` |
| `modules/croksor/abi-exports.json:1-126` & `Check-AbiExports.py` | Strict 1:1 manifest checked by `Check-AbiExports.py` and `test_abi_exports.py` (`coreExports`, `featureExports`, `removedExports`). | Register EVERY new `#[unsafe(no_mangle)] pub unsafe extern "C" fn nsp_pipeline_*` alphabetically in `coreExports`. Do NOT bump `crateVersion` unless syncing `Cargo.toml`, `Cargo.lock`, and `abi-exports.json` together (`Check-AbiExports.py:57-73`). |
| `modules/croksor/src/dsp/output_processing.rs:85-107` & `src/dsp/convolution.rs` | `Processor` ALREADY supports `channels = 2` (up to `32`), 16 global + 16/ch EQ bands, zero-latency UPOLS `ConvolverBank` (≤65,536 taps/ch), 0–48,000 frame delay, mute/invert masks, and 4× true-peak lookahead limiter! | **Zero core DSP rewrite needed!** Simply allow `Processor` + `ConvolverBank` to attach to 2-ch `Backend::Binaural` pipelines for stereo HpTF EQ + stereo HpTF/BRIR FIR + true-peak limiting. |

### 3.2 Layer 2: `contracts/output-layouts.json` & `modules/zig-scheduler` (Config, Validation & Orchestration)

| File & Exact Line Range | Current Constraint Blocking Binaural | Phase 0 Surgical Change |
|---|---|---|
| `contracts/output-layouts.json:1-15` | Has `deviceLayouts: [{"id":"2.0","channels":["L","R"]}]` and 7 speaker `layouts` (`5.1.2`..`9.1.6`). | Keep speaker `layouts` unchanged; `"2.0"` already exists in `deviceLayouts`. (No breaking change to `tools/Generate-OutputLayouts.py`!) |
| `modules/zig-scheduler/playback.schema.json` | • `renderer` (L68-75): `["roar", "olr", "lira"]` only.<br>• `outputProcessing.{trim,delayFrames,mute,invert}` (L190-229): **`minItems: 8, maxItems: 16`** (blocks 2-ch stereo!).<br>• `allOf` L1057-1067: `sourcePolicy == "unified"` forces `renderer in ["roar", "olr"]`.<br>• `allOf` L1085-1126: `outputBackend == "wasapi"` locks `renderer` and expects `lsac` (`desktop_playback.zig:543`).<br>• `allOf` L1296-1325: `lsac.enabled == true` forces `wasapi` + `7.1.4`. | • Add `"binaural"` to `renderer` enum (`["roar", "olr", "lira", "binaural"]`).<br>• Add top-level optional `"binaural"` object property (parallel to `"lsac"` at L789-930): `{ enabled, mode: "crossfeed"|"hybrid"|"brir", equalLoudnessMatch, sofaFile, brirFile, headRadiusMm, maxDirectObjects, hoaOrder, externalization, rt60MidS, roomDimsM, drrFrontProtectDb, lfeGainDb, crossfeed: {...}, headTracking: { enabled, source: "none"|"osc"|"opentrack"|"usb-imu", port } }`.<br>• Relax `outputProcessing.{trim,delayFrames,mute,invert}` `minItems: 2` (or validate exact length `2` when `renderer == "binaural"` / `lsac`, `8..16` for speaker layouts) so stereo HpTF EQ + UPOLS FIR convolution + 2-ch calibration work uniformly on **BOTH `wasapi` AND `asio` (2-ch headphone DAC)**!<br>• Allow `sourcePolicy == "unified"` when `renderer == "binaural"`.<br>• Allow `outputBackend == "wasapi"` when EITHER `lsac.enabled == true` OR `renderer == "binaural"` (mutually exclusive — reject `lsac.enabled && renderer == "binaural"` with explicit error `BinauralConflictsWithLsac`). |
| `modules/zig-scheduler/desktop_playback.zig` | • `select()` (L255-268): rejects anything outside `"roar"`/`"olr"`/`"lira"`.<br>• `deviceLayout()` (L325), `channelCount()` (L328), `processingConfig()` (L331-413), `liveDspTarget()` (L437-447), `labels()` (L448-455): only check `self.lsacEnabled()`.<br>• `validate()` (L525): `unified` requires `renderer == "roar"`.<br>• `validate()` (L543): `wasapi` requires `self.lsacEnabled()` (`WasapiRequiresLsac48000`).<br>• `processingConfig()` (L407) & `liveDspTarget()` (L443): disable `convolution` whenever `lsacEnabled()` or `wasapi`! | • Add `pub fn binauralEnabled(self: Config) bool` (`std.mem.eql(u8, self.renderer, "binaural")`) and `pub fn isStereoDevice(self: Config) bool` (`self.lsacEnabled() or self.binauralEnabled()`).<br>• Update `select()` to accept `"binaural"` (with `mode == null`).<br>• Update `deviceLayout()`, `channelCount()`, `labels()`, and `processingConfig()` to use `isStereoDevice()` (`"2.0"`, 2 channels `["L", "R"]`).<br>• **Enable `convolution_supported = !self.lsacEnabled()`** (so `binaural` gets full 65,536-tap UPOLS stereo FIR convolution on BOTH WASAPI and ASIO, while legacy `lsac` behavior remains 100% unchanged!).<br>• Update `validate()` L525 (`unified` allows `"roar"` or `"binaural"`), L543 (`wasapi` requires `self.isStereoDevice()` and `sampleRate == 48000`), and L629 (allow 2-ch `outputProcessing` arrays when `binauralEnabled()`).<br>• Keep ASIO `sources()`/`physical()` accepting 2-ch physical routing (e.g. DAC outputs `[0, 1]` or `[2, 3]` for headphone out on multi-out ASIO interfaces!). |
| `modules/zig-scheduler/native.zig:215-310` (`Pipeline`) | `initUnified` / `initOptionsBass` dispatches only to `nsp_pipeline_create_unified_v2/v3`, `nsp_pipeline_create_lsac_live`, `nsp_pipeline_create_live`. | Add `Pipeline.initBinaural(...)` binding `nsp_pipeline_create_binaural_unified_v1` / `nsp_pipeline_create_binaural_live` and helper methods `updateBinauralConfig(...)` and `setHeadPose(...)`. |
| `modules/zig-scheduler/host.zig:403, 582-660, 741` | Creates `pipelines[0..]` via `initUnified`/`initNotebookLive`/`initLive`; writes `telemetry-routing.json` (`adapter: "LSAC" | null`). | Route `renderer == "binaural"` to `n.Pipeline.initBinaural(...)`, attach `wasapi` or 2-ch `asio` sink + 2-ch `ConvolverBank`, and report `.adapter = if (self.binaural_enabled) "Binaural" else if (self.lsac_enabled) "LSAC" else null` in `telemetry-routing.json`. |
| `modules/zig-scheduler/backend.zig:555-575, 1086` & `web_host.zig:1583-1620` | `reload-dsp` strips `lsac.*` live fields & gates convolution on `!lsacEnabled()`. `web_host.zig` routes `/api/web/config/*`, `/api/web/dsp/apply`, `/api/web/test-signal/*`, `/api/web/presets/*`. | Support live-reloadable binaural parameters (mode switch, externalization, crossfeed, head radius, room params) via `reload-dsp` (leaving `sofaFile` / `brirFile` either live-prepared via snapshot pattern like `loadConvolutionSnapshot` or structural restart in Phase 0), and add optional `POST /api/web/binaural/head-pose` or UDP/local socket bridge in Phase 2. |

### 3.3 Layer 3: `modules/visualization-frontend` (Web Config Portal & Observatory)

| File & Exact Line Range | Current Behavior | Phase 0 Surgical Change |
|---|---|---|
| `modules/visualization-frontend/configuration-model.js` | • `deviceChannels` (L5): `value.outputBackend==='wasapi'?['L','R']:layoutFor(value.outputLayout).channels`.<br>• `prepare()` (L413-479) & `finish()` (L559-598): normalizes `lsac` and strips inactive fields.<br>• `hasStructuralChanges()` (L659): classifies live DSP vs restart-required changes. | • Update `deviceChannels`: return `['L','R']` when `value.outputBackend === 'wasapi' || value.renderer === 'binaural'`.<br>• Add default `binaural` normalization in `prepare()`/`finish()` (mutually exclusive with `lsac.enabled`).<br>• Classify real-time binaural tweaks (mode, externalization, crossfeed, lfeGainDb) as live-apply in `hasStructuralChanges()`, and `renderer` / `sofaFile` / `brirFile` changes as structural (until async snapshot hot-swap lands). |
| `modules/visualization-frontend/configuration.js` | • L2089: `field(body,'renderer',...,['roar','lira'],...)`.<br>• L2093: `outputLayout` disables non-`7.1.4` on `wasapi`.<br>• L2116: **`if (working.outputBackend !== 'wasapi') { renderConvolution(channelLabels); }`**.<br>• L2121-2297: Channel calibration uses `calibrationPrefix = working.outputBackend === 'wasapi' ? 'lsac' : 'outputProcessing'`.<br>• L2374: `wasapiUpmix` shown only when `7.1.4 && renderer === 'roar'`. | • L2089: add `'binaural'` option to `renderer` selector.<br>• L2081: show `lsac.filterFile` ONLY when `working.outputBackend === 'wasapi' && working.renderer !== 'binaural'`.<br>• L2116: change gate to `if (!working.lsac?.enabled)` so **stereo UPOLS FIR convolution (HpTF / BRIR)** is unlocked for `binaural` on both WASAPI and ASIO!<br>• L2122: use `calibrationPrefix = working.lsac?.enabled ? 'lsac' : 'outputProcessing'` (2-ch `outputProcessing` for `binaural`).<br>• Render dedicated **Binaural Engine** section (Live Apply: 3-mode selector `Reference Crossfeed` / `Dynamic Hybrid Spatial` / `Measured BRIR`, Externalization slider, Head Radius mm, Equal-Loudness toggle, SOFA/BRIR path inputs, Head-Tracker selector).<br>• Allow `wasapiUpmix` when `renderer === 'binaural'` in unified mode (stereo music → 7.1.4 → hybrid binaural!). |
| `modules/visualization-frontend/i18n-messages.js` | Enforces strict EN/ZH key parity (`test-i18n.js` checks every key & placeholder!). | Add every new `config.binaural.*` key in BOTH `en` and `zh` dictionaries with matching `{placeholders}` and run `node test-i18n.js`. |
| `modules/visualization-frontend/index.html`, `app.js`, `listener-follow.js` | `listener-follow.js:5-22` models `[yaw, pitch, roll]` visual lean; `index.html:15` `#signalPath` shows live chain; `#channels` shows render-ready channel meters. | Phase 0: display `Binaural` mode cleanly in `#signalPath` and 2-ch `L`/`R` meters in `#channels` without errors. Phase 2/3: feed live `HeadPose` quaternion from telemetry into `listener-follow.js` (`directPose` override) and expose Binaspect ITD/ILD/IC/SE panel. |

### 3.4 Layer 4: Build & CI Plumbing

| File & Exact Line Range | Required Update |
|---|---|
| `tools/ci/Prepare-Windows.ps1:207` | Add `'modules/binaural-renderer/Cargo.toml'` to the `cargo fetch --locked --target x86_64-pc-windows-gnullvm` manifest list. |
| `.github/workflows/windows-build.yml:59, 69` | Add `'modules/binaural-renderer/Cargo.lock'` to `hashFiles(...)` cache keys for Cargo registry and incremental Rust builds. |
| `tools/ci/Lint-Windows.ps1:28-33` | Add `@{ Name = 'binaural-renderer'; Manifest = 'modules/binaural-renderer/Cargo.toml'; Config = @(); Env = @{} }` to `$crates` (`rustfmt --check` + `clippy --no-deps --locked --offline -- -D warnings`). |
| `tools/ci/Test-Candidate.ps1:3, 18` + new suite block | Add `'Binaural'` to `[ValidateSet(...)]`, include `(Test-ShouldRun 'Binaural')` in `$needsCargo`, and add an offline `Binaural` test block running `cargo +1.97.1-x86_64-pc-windows-gnullvm test --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/Cargo.toml --target-dir build/ci-test/binaural-renderer`. |
| `tools/Build-Product.ps1` | No separate DLL step needed if `nsp-binaural` is statically linked into `nsp_croksor.dll` (same model as `nsp-lsac-adapter`), and `Check-AbiExports.py` automatically validates the new Croksor C exports at `L34`. |
| `AGENTS.md` | Document `Binaural` in the `-Suite` list and offline Cargo test commands once Phase 0 lands. |

---

## 4. Mandatory Phase 0 Offline Contract Test Suite Specification

All tests live in `modules/binaural-renderer/tests/phase0_contracts.rs` (and `modules/croksor/src/packet.rs` integration tests) and MUST run **100% silently offline** (zero hardware audio devices opened, deterministic fixed PRNG seeds, finite runtime `< 5 s` in release/test opt-level 3).

| # | Contract Test | Stimulus / Setup | Mandatory Pass Criterion (Hard Tolerance) |
|---|---|---|---|
| **T1** | **Coordinate & SH Sign Invariants** | Round-trip Windows `ISpatialAudioClient` Cartesian `[x_right, y_up, z_back]` → spherical `(az, el, dist)`; test `ACN`/`SN3D` ↔ `N3D` ($\sqrt{2n+1}$) scaling; test `z-x-y` quaternion head-pose inverse rotation (`+90°` yaw moves front source to `-90°` right ear). | Max coordinate/rotation error `< 1e-6 rad`; exact sign conventions verified for all 6 cardinal axes (`±X, ±Y, ±Z`). |
| **T2** | **Staggered Signed Impulses (Convolution & Routing Integrity)** | Inject signed unit impulses staggered by prime offsets (`+0.5` / `-0.5`) into every dynamic object slot and every 7.1.4 bed channel; compare partitioned/overlap-save path vs direct time-domain FIR reference. | Residual error **`< -110 dB`** (`< 3.16e-6` linear); zero `NaN`/`Inf`; zero DC offset (`< -120 dBFS`); exact total latency match (`±0` samples). |
| **T3** | **Low-Frequency ITD Precision & Zero LF Mono-Summing** | Render band-limited tones & 1-octave pink-noise bursts at `31.5, 63, 125, 250, 500, 1000, 1500 Hz` for lateral azimuths (`±30°, ±60°, ±90°`) through BOTH Path A and Path B; measure fine-structure cross-correlation ITD. | ITD error **`< 20 µs`** across **`31.5–1500 Hz`** (strictly below `acoustics-kb ID=187` `50–60 µs` human MAITD); **FAIL** if interaural phase collapses toward `0 µs` below `200 Hz` (proves zero LF mono-summing!). |
| **T4** | **Discrete LFE Isolation** | Drive `0 dBFS` `60 Hz` sine on `BedChannel::LowFrequency` (`typ = 16`) with all other channels silent across all 3 modes and under continuous `360°` head yaw rotation. | `|L - R| < -120 dBFS` (exact symmetric non-spatialized bypass); zero directional early-reflection bleed; zero head-rotation modulation (`< 0.01 dB`). |
| **T5** | **Continuous Motion Sweep (Zero Comb-Notch / Zipper)** | Sweep a `1 kHz + 4 kHz + 8 kHz` coherent multi-tone object continuously through `360°` azimuth and `-30°..+60°` elevation at `180°/s` across `480`-frame blocks (and simultaneously sweep `AtomicHeadPoseSlot` at `400 Hz`). | Zero discontinuities (`max |Δx|` bounded vs stationary envelope); zero >`3 dB` broadband comb-filtering notch across block boundaries (proving minimum-phase + decoupled fractional ITD interpolation). |
| **T6** | **Diffuse-Field EQ (`DTF`) & Late-Reverb Coherence `IC(f)`** | Compute power-averaged spatial transfer function across uniform spherical grid (Path A & Path B); measure late reverb (`> 50 ms`) narrowband interaural coherence `IC(f)` from `100 Hz` to `4 kHz` and Schroeder Energy Decay Curve (EDC) across mixing time `t_m`. | Spatial power average within **`±1.5 dB`** of flat across `2–4 kHz` (prevents double ear-canal peak coloration); late-tail `IC(f)` tracks $\operatorname{sinc}(2\pi f d_{\text{ear}}/c)$ within RMS error `< 0.15`; Schroeder EDC monotonic with `< 0.5 dB` step across `t_m`. |
| **T7** | **Minimum-Phase HpTF Zero Pre-Echo** | Construct an asymmetric minimum-phase inverse FIR from a synthetic headphone FR with a sharp `-14 dB` notch at `11.5 kHz` (`>= 8×` FFT Hilbert decomposition, `<= 6 dB` boost cap, `> 10 kHz` 2-oct smoothing); convolve a unit impulse placed at sample `t0`. | **Strict zero pre-echo**: all energy for `t < t0` is `< -120 dBFS`; max peak boost in the `11.5 kHz` notch `<= +6.05 dB`. |
| **T8** | **Equal-Loudness Mode Switching & True-Peak Ceiling** | Feed a `-18 LUFS` calibrated 7.1.4 + 4-object pink-noise/speech test scene through Mode 1 (`ReferenceCrossfeed`), Mode 2 (`DynamicHybridSpatial`), and Mode 3 (`MeasuredControlRoomBrir`), plus live mode crossfade transitions; measure `ITU-R BS.1770-5` loudness (LFE weight = `0`) and 4× oversampled True Peak after Croksor `Processor` limiter. | Inter-mode loudness delta **`<= ±0.5 LU`**; mode-switch click transient `< -60 dBFS` relative residual; post-limiter 4× True Peak **`<= -1.0 dBTP`** (when configured with `-1.0 dBTP` ceiling). |
| **T9** | **Real-Time Zero-Allocation & Discontinuity Safety** | Install a thread-local counting global allocator in `tests/phase0_contracts.rs`; after `BinauralEngine::new(...)` warmup, assert **`0` heap allocations and `0` deallocations** during 200 consecutive calls to `process_block(...)`, `AtomicHeadPoseSlot::load()`, mode crossfades, and `reset()`. Also assert bit-exact silence + fresh-engine parity after `reset()` and safe error return on `NaN`/`Inf` input. | `alloc_count == 0 && dealloc_count == 0` across all 200 hot-path blocks; `NonFiniteInput` error returned without corrupting state; post-`reset()` matches fresh instance bit-for-bit. |

---

## 5. Repo Hygiene, Toolchain Bootstrap & CI Gate Checklist

> **Windows PowerShell 5.1 Shell Rule**: Always use `;` (never `&&` or `||`), check `$LASTEXITCODE`, and invoke `& npm.cmd` / `& stitch.cmd` instead of bare `.ps1` shims blocked by ExecutionPolicy.

### 5.1 Cold Bootstrap (Required Once on a Fresh Clone)
A fresh clone of `d:\merula` has no `work/` directory (no pinned Rust `1.97.1-x86_64-pc-windows-gnullvm`, Zig `0.13.0`, LLVM-MinGW, or `work/roar-product-1.1`). Bootstrap all pinned tools offline-reproducibly into `work/` (gitignored):

```powershell
Set-Location d:\merula
./tools/ci/Prepare-Windows.ps1 -Stage All
```

### 5.2 Complete Pre-Commit & CI Gate Checklist (Run Before Opening Any PR)

1. **Native Rust, Zig & PowerShell Strict Lint** (zero warnings):
   ```powershell
   ./tools/ci/Lint-Windows.ps1
   ```
2. **Full Product Build + Croksor C ABI Export Verification**:
   ```powershell
   ./tools/Build-Product.ps1 -Python (Get-Command python.exe).Source -MediaFoundation -PcmCapture -BrowserIdentity -Wasapi
   ./modules/freesurround/Build.ps1 -TargetDirectory build/freesurround-mature480 -Window 480 -HalfHop
   ```
3. **Targeted & Full Offline Contract Test Suites**:
   ```powershell
   # Fast iteration on Binaural + Core:
   ./tools/ci/Test-Candidate.ps1 -Python (Get-Command python.exe).Source -Suite Binaural,Core
   # Full CI gate before PR:
   ./tools/ci/Test-Candidate.ps1 -Python (Get-Command python.exe).Source -Suite All
   ```
4. **Cross-Platform Static, Python, Markdown & Frontend Checks** (matches `.github/workflows/lint.yml`):
   ```powershell
   ruff check tools modules; if ($LASTEXITCODE) { throw 'ruff check failed' }
   ruff format --check tools modules; if ($LASTEXITCODE) { throw 'ruff format failed' }
   python tools/Check-MarkdownEncoding.py .; if ($LASTEXITCODE) { throw 'markdown encoding failed' }
   python -m unittest discover -s tools/ci -p 'test_*.py' -v; if ($LASTEXITCODE) { throw 'tools/ci tests failed' }
   python -m unittest discover -s modules/croksor -p 'test_*.py' -v; if ($LASTEXITCODE) { throw 'croksor python tests failed' }
   Push-Location modules/visualization-frontend; & npm.cmd run test:offline; $rc = $LASTEXITCODE; Pop-Location; if ($rc) { throw 'frontend tests failed' }
   node --test modules/browser-identity/atomic-file.test.mjs; if ($LASTEXITCODE) { throw 'browser-identity test failed' }
   ```
5. **Update `docs/core-source-manifest.json` & Verify Candidate Boundary**:
   - **Critical Rule (`tools/ci/Verify-Candidate.py:34-99`)**:
     - Every **git-tracked** file (except `docs/core-source-manifest.json` itself) MUST exist in `docs/core-source-manifest.json` with its **LF-normalized SHA-256** (`raw.replace(b"\r\n", b"\n")`).
     - Newly added first-party files MUST use `"origin": "public-maintained"` and the current `"publicBaseRevision"` from `docs/core-source-manifest.json` (`"cf9badb42061e90250489a6e336325bb42b8da10"`).
     - **Untracked files** (e.g., local working drafts before `git add`) are NOT flagged by `Verify-Candidate.py`, **but the moment you `git add` any file (including `docs/binaural/*.md` or `modules/binaural-renderer/**`), `Verify-Candidate.py` will fail with `Tracked source omitted from manifest` until registered!**
     - Every relative Markdown link inside tracked `.md` files is validated against disk (`Verify-Candidate.py:78-88`), and forbidden extensions (`.wav`, `.f32`, `.dll`, `.exe`, `.pdb`, `.obj`, `.o`, `.rlib`, `.pyd`) or developer paths/credentials are hard-rejected.
   - Refresh manifest hashes deterministically (after `git add` of new files):
     ```powershell
     @'
     import hashlib, json, subprocess
     from pathlib import Path

     root = Path(".")
     manifest_path = root / "docs/core-source-manifest.json"
     manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
     base_rev = manifest["publicBaseRevision"]
     by_path = {entry["path"]: entry for entry in manifest["files"]}
     tracked = [p for p in subprocess.check_output(["git", "ls-files", "-z"]).decode().split("\0") if p and p != "docs/core-source-manifest.json"]

     updated = []
     for rel in sorted(tracked):
         raw = (root / rel).read_bytes()
         digest = hashlib.sha256(raw.replace(b"\r\n", b"\n")).hexdigest()
         entry = by_path.get(rel, {"path": rel, "origin": "public-maintained", "publicBaseRevision": base_rev})
         entry["sha256"] = digest
         updated.append(entry)

     manifest["files"] = updated
     manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n")
     '@ | python -
     python tools/ci/Verify-Candidate.py
     ```
   - Confirm `"problems": []` and exit code `0` before committing.
