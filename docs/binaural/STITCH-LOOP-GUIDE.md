# Merula Binaural Spatial Engine — Stitch Loop & Master Skill Guide

> **Target Repository**: `creep-crow/Merula` (`Apache-2.0`, Repo ID `a5c30d0e-95e7-4ece-9cfa-15d305fdbbf1`)
> **Dedicated Stitch Workspace**: `4d0ccbd6-7588-4d62-97b1-4ef01c1df141` (`displayName: "merula"`)
> **Priority Group**: `9975666b-e744-4b7b-8526-f13bd836d3de` (`"Binaural Spatial Engine"`, `#0F766E`, `order: 1`)
> **Master Workspace Skill**: `merula-binaural-architecture` (`isSystemDefault: false`, `isReadOnly: false`)

---

## 1. Dedicated Workspace & Isolation Contract

Merula's binaural autonomous research and auditing loops live in a **dedicated single-repository Stitch workspace** completely isolated from the legacy multi-repository workspace (`06b0de8c-1f46-4d10-8d17-ce23e3b18853`, `"111"`):

| Field | Verified Live Value |
|---|---|
| Workspace ID | `4d0ccbd6-7588-4d62-97b1-4ef01c1df141` |
| Resource Name | `workspaces/4d0ccbd6-7588-4d62-97b1-4ef01c1df141` |
| Display Name | `merula` |
| Organization | `organizations/2dcfb4c4-c336-4703-9292-f5262f37d333` (`creep-crow`) |
| Attached Repository | `creep-crow/Merula` (`id: a5c30d0e-95e7-4ece-9cfa-15d305fdbbf1`, sole repo) |
| Binaural Priority Group | `9975666b-e744-4b7b-8526-f13bd836d3de` (`Binaural Spatial Engine`, `#0F766E`, `order: 1`) |
| Local Repo Pinning | **None** (do not commit `.stitch.json` or `.stitch/` into `d:\merula`; pass `-w 4d0ccbd6-7588-4d62-97b1-4ef01c1df141` explicitly) |

---

## 2. Four Project Loops and Phase-Gated Workflow (`CREATE_SUGGESTIONS`)

All four project loops are scoped to **`creep-crow/Merula` only**, pinned to `autonomyLevel: "CREATE_SUGGESTIONS"`, grouped under `Binaural Spatial Engine` (`9975666b-e744-4b7b-8526-f13bd836d3de`), and governed by `merula-binaural-architecture`. One domain Loop is primary in each implementation phase. The integration Loop controls the gate and never becomes a second domain owner.

### Summary Matrix

| # | Loop ID | Phase role | Exclusive scope | Handoff |
|---|---|---|---|---|
| **Loop 1** | `zpm0_WtiI6Y` | **Phase 1 primary** | `SceneIngest`/`SceneFrame`; core SOFA and `Data.Delay`; Path A DTF/ITD and DVF; Path B AmbiX; coordinates; LFE. | Handoff `SceneFrame`, HRTF/SOFA and HOA reports, and offline fixtures. |
| **Loop 2** | `HqZTNO6vfrA` | **Phase 2 primary** | Path C, crossfeed, three modes, RDE, SDN, FDN/DVN, 400 Hz head tracking, latency, and OS double-spatialization detection. | Handoff `RoomProfile`, mode/loudness contracts, pose timing, traces, and EDC/IC(f). |
| **Loop 3** | `RKawVBD_8hk` | **Phase 3 primary** | L0/L1 HpTF, min-phase inversion, HRTF selection, user-facing `.sofa` profiles, 2-channel WASAPI/ASIO calibration, and Observatory diagnostics. | Handoff calibration schemas and fixtures, output compatibility, selection evidence, and accessibility results. Core SOFA parsing stays with Loop 1. |
| **Loop 4** | `IVUmqCctgM0` | **All phase gates** | Cross-layer phase selection, handoff integrity, evidence completeness, compatibility, manifest, licensing, and release readiness. | Consumes the three domain reports and emits one `PASS`, `BLOCKED`, or `NOT READY` state per phase. |

### Verbatim Loop Definitions (Live in Stitch)

#### Loop 1 — `zpm0_WtiI6Y`
- **Resource Name**: `workspaces/4d0ccbd6-7588-4d62-97b1-4ef01c1df141/goals/zpm0_WtiI6Y`
- **Autonomy Level**: `CREATE_SUGGESTIONS`
- **Group ID**: `9975666b-e744-4b7b-8526-f13bd836d3de`
- **Objective (Immutable)**:
  > Hybrid Binaural Spatial Rendering & Localization Accuracy for creep-crow/Merula only. Preserve unquantized 3D object coordinates, low-frequency ITD, spectral DTF accuracy, and LFE isolation through hybrid direct-object and Ambisonic binaural rendering.
- **Description**:
  > Only creep-crow/Merula. Use skill merula-binaural-architecture. Operate as the primary owner only for Phase 1 and as a contract reviewer in Phases 0, 2, and 3. Phase 0 validates the renderer-agnostic SceneFrame and DecodedBlock contracts, raw [f64; 3] object and bed/LFE preservation, core SOFA metadata and Data.Delay parsing, HrtfProvider boundaries, and Path A/B offline fixtures. Phase 1 owns Path A discrete-object DTF and ITD, near-field DVF, SUpDEq/MC-TA spherical upsampling, Path B AmbiX MagLS/BiMagLS covariance decoding, coordinate conventions, and the strict LFE bypass. Phases 2 and 3 review only the spatial handoff and regression surface. Produce canonical handoff artifacts for Loop 2, Loop 3, and the integration gate: a validated SceneFrame contract, an HRTF/SOFA core report, an HOA convention report, and quantitative offline fixtures. Keep core SOFA parsing and DTF/ITD primitives here. Do not own room, BRIR, crossfeed, head-tracker transport, HpTF calibration, user-facing profile import, 2-channel UI, or CI implementation. Verify silently with exact sample rate, block size, tolerances, license provenance, and no hardware playback. Every suggestion must name the phase, symbol or path, input and output contract, expected and observed numbers, and next handoff. Deduplicate against existing insights before suggesting. Leave hot-loop optimization to nglBG4B3Nzw, CI/CD to iJjwPfunopU, security to MQx8vG4FG1E, and code health to 81nxX-ifaYY.

#### Loop 2 — `HqZTNO6vfrA`
- **Resource Name**: `workspaces/4d0ccbd6-7588-4d62-97b1-4ef01c1df141/goals/HqZTNO6vfrA`
- **Autonomy Level**: `CREATE_SUGGESTIONS`
- **Group ID**: `9975666b-e744-4b7b-8526-f13bd836d3de`
- **Objective (Immutable)**:
  > Dynamic Externalization, Room Alignment & Low-Latency Head Tracking for creep-crow/Merula only. Deliver credible out-of-head localization, real-room acoustic alignment, equal-loudness three-mode monitoring, and lock-free sub-20 ms head tracking without comb-filter coloration or double spatialization.
- **Description**:
  > Only creep-crow/Merula. Use skill merula-binaural-architecture. Operate as the primary owner only for Phase 2 and as a contract reviewer in Phases 0, 1, and 3. Phase 0 defines the room, mode-switch, loudness, and head-pose contracts and their deterministic fixtures. Phase 1 reviews only the direct-object and HOA handoff from Loop zpm0\_WtiI6Y. Phase 2 owns Path C externalization, Reference Crossfeed, Dynamic Hybrid Spatial and Measured Control Room BRIR mode behavior, real-room RDE alignment, physical SDN early reflections, FDN or Dark Velvet Noise late tail, the lock-free 400 Hz 3DoF/6DoF tracker transport, motion-to-sound latency, and Windows Sonic or Dolby Access double-spatialization detection. Phase 3 reviews only the contract consumed by the calibration and Observatory surfaces. Produce canonical handoff artifacts for Loop 3 and the integration gate: RoomProfile and mode contracts, HeadPoseSlot timing evidence, deterministic pose traces, EDC/IC(f) measurements, and loudness parity results. Keep core SOFA parsing, direct-object and HOA primitives in Loop zpm0\_WtiI6Y. Keep HpTF calibration, user-facing profile import, 2-channel UI, and head-pose diagnostics in Loop RKawVBD\_8hk. Verify silently with exact fixture parameters, zero audio-thread allocations or locks, no hardware playback, and explicit expected versus observed values. Every suggestion must name the phase, symbol or path, contract, next handoff, and blocker status. Deduplicate before suggesting. Leave hot-loop optimization to nglBG4B3Nzw, CI/CD to iJjwPfunopU, security to MQx8vG4FG1E, and code health to 81nxX-ifaYY.

#### Loop 3 — `RKawVBD_8hk`
- **Resource Name**: `workspaces/4d0ccbd6-7588-4d62-97b1-4ef01c1df141/goals/RKawVBD_8hk`
- **Autonomy Level**: `CREATE_SUGGESTIONS`
- **Group ID**: `9975666b-e744-4b7b-8526-f13bd836d3de`
- **Objective (Immutable)**:
  > HRTF Personalization, Robust HpTF Calibration & Binaural UX for creep-crow/Merula only. Deliver seating-robust minimum-phase headphone calibration, evidence-based multi-human HRTF personalization, open SOFA import, 2-channel WASAPI Exclusive and ASIO output calibration, and live WebGL2 binaural diagnostics.
- **Description**:
  > Only creep-crow/Merula. Use skill merula-binaural-architecture. Operate as the primary owner only for Phase 3 and as a contract reviewer in Phases 0, 1, and 2. Phase 0 defines and checks the 2-channel outputProcessing, calibration-state, and Observatory data contracts without weakening legacy renderer behavior. Phase 1 reviews the DTF-to-HpTF boundary and verifies that personalization cannot alter Loop zpm0\_WtiI6Y core spatial primitives. Phase 2 consumes the room, mode, and head-pose contracts from Loop HqZTNO6vfrA and verifies diagnostics without owning tracker transport. Phase 3 owns L0/L1 seating-robust HpTF calibration, minimum-phase zero-pre-echo inversion, multi-human Bayesian HRTF selection, user-facing .sofa profile import and validation, 2-channel WASAPI Exclusive and ASIO calibration, and Observatory WebGL2 ITD/ILD/IC/SE diagnostics. Core AES69 SOFA parsing remains in Loop zpm0\_WtiI6Y. Produce canonical handoff artifacts for the integration gate: calibration profile schemas, min-phase and boost-cap fixtures, selection evidence, outputProcessing compatibility results, and i18n/accessibility test results. Verify silently with exact fixture parameters, schema and ABI contracts, offline JS tests, no hardware playback, and explicit expected versus observed values. Every suggestion must name the phase, symbol or path, contract, next handoff, and blocker status. Deduplicate before suggesting. Leave generic UI to YJrLfbb2W0k, CI/CD to iJjwPfunopU, performance-only work to nglBG4B3Nzw, security to MQx8vG4FG1E, and code health to 81nxX-ifaYY.

#### Loop 4 — `IVUmqCctgM0`
- **Resource Name**: `workspaces/4d0ccbd6-7588-4d62-97b1-4ef01c1df141/goals/IVUmqCctgM0`
- **Autonomy Level**: `CREATE_SUGGESTIONS`
- **Group ID**: `9975666b-e744-4b7b-8526-f13bd836d3de`
- **Objective (Immutable)**:
  > Cross-Layer Binaural Integration and Phase-Gate Readiness for creep-crow/Merula only.
- **Description**:
  > Only creep-crow/Merula. Use skill merula-binaural-architecture. Own cross-layer phase gates, handoff integrity, and release readiness. This is a coordination and evidence loop, not an alternate DSP, UI, CI, security, performance, or code-health owner. Read RESEARCH-REPORT.md, ARCHITECTURE.md, FOUNDATION-HANDOFF.md, STITCH-LOOP-GUIDE.md, the current git revision, and active Stitch insights. Determine the active phase from the handoff roadmap and changed paths. For Phase 0, gate crate/API creation, SceneIngest and Backend::Binaural seams, schema and Zig scheduler wiring, frontend contracts, offline tests, backward compatibility, licensing, and the source manifest. For Phase 1, gate Loop zpm0\_WtiI6Y outputs and their consumers. For Phase 2, gate Loop HqZTNO6vfrA room, mode, head-tracker, latency, and output-processing handoffs. For Phase 3, gate Loop RKawVBD\_8hk calibration, profile, UX, accessibility, and diagnostics handoffs. At each gate require exact commands, fixture parameters, expected and observed values, changed paths, owner, blockers, and the next gate. Check that dependent-phase work is not proposed while an earlier hard exit gate is blocked. Check silent offline verification, zero audio-thread allocation or locks, Apache-2.0 provenance, legacy compatibility, docs encoding, and docs/core-source-manifest.json coverage. Deduplicate open, resolved, and dismissed insights. Report exactly one gate state per phase as PASS, BLOCKED, or NOT READY and suggest only the smallest next action. Leave domain details to zpm0\_WtiI6Y, HqZTNO6vfrA, and RKawVBD\_8hk, CI implementation to iJjwPfunopU, security to MQx8vG4FG1E, performance-only work to nglBG4B3Nzw, and code health to 81nxX-ifaYY.

### Untouched Workspace Starter Loops (Coexisting in `4d0ccbd6-7588-4d62-97b1-4ef01c1df141`)

| Loop ID | Template | Title | Handoff Role |
|---|---|---|---|
| `iJjwPfunopU` | `cicd-best-practices` | Strengthen CI/CD Best Practices | CI workflows, pre-commit hooks, release artifacts |
| `YJrLfbb2W0k` | `product-excellence` | Maintain Product Excellence | General non-binaural UI/UX polish & product ergonomics |
| `MQx8vG4FG1E` | `security-hardening` | Harden Application Security | Supply chain, secrets, untrusted input/parser hardening |
| `nglBG4B3Nzw` | `performance-optimization` | Optimize System Performance | Pure hot-path SIMD/allocation/latency micro-optimization |
| `81nxX-ifaYY` | `code-health` | Improve Code Health | Dead code removal, deduplication, API deprecation |

---

## 3. Master Workspace Skill (`merula-binaural-architecture`)

- **Resource Name**: `workspaces/4d0ccbd6-7588-4d62-97b1-4ef01c1df141/skills/merula-binaural-architecture`
- **Status**: Custom (`isSystemDefault: false`, `isReadOnly: false`)
- **Description**: `Authoritative architecture, psychoacoustic invariants, Apache-2.0 licensing redlines, codebase seams, phase gates, handoff contracts, and offline verification rules for the four Merula Binaural Loops in creep-crow/Merula.`

### Verbatim Live Skill Content

````markdown
# Merula Next-Generation Binaural Spatial Audio Architecture

Apply this skill **only** to the four Merula Binaural Spatial Engine Loops in `creep-crow/Merula` (workspace `4d0ccbd6-7588-4d62-97b1-4ef01c1df141`, priority group `9975666b-e744-4b7b-8526-f13bd836d3de`). If none of those four loops is active, skip this skill.

## 1. Loop Ownership, Phase Roles & Non-Overlapping Handoff Matrix

The four project loops share one active phase from `FOUNDATION-HANDOFF.md`. One domain loop is primary in each implementation phase. The other domain loops review only consumed contracts. The integration loop decides gates and never implements DSP, UI, CI, security, performance, or code-health changes.

| Loop ID | Primary phase | Exclusive ownership | Handoff |
|---|---|---|---|
| `zpm0_WtiI6Y` | P1 | `SceneIngest` and `SceneFrame` fidelity, core AES69 SOFA and `Data.Delay`, Path A DTF/ITD and DVF, Path B AmbiX MagLS/BiMagLS, coordinates, and LFE bypass. | `SceneFrame`, HRTF/SOFA report, HOA report, and offline fixtures. |
| `HqZTNO6vfrA` | P2 | Path C, Crossfeed, three modes, RDE, SDN, FDN/DVN, 400 Hz head tracking, latency, and OS double-spatialization detection. | `RoomProfile`, mode/loudness contracts, pose timing, traces, and EDC/IC(f). |
| `RKawVBD_8hk` | P3 | L0/L1 HpTF, min-phase inversion, HRTF selection, user-facing `.sofa` profiles, 2-channel WASAPI/ASIO calibration, and Observatory diagnostics. | Calibration schemas and fixtures, output compatibility, selection evidence, and accessibility results. Core SOFA parsing stays with `zpm0_WtiI6Y`. |
| `IVUmqCctgM0` | All gates | Phase selection, handoff integrity, evidence completeness, compatibility, manifest, licensing, and release readiness. | One `PASS`, `BLOCKED`, or `NOT READY` state per phase and the smallest next action. |

### 1.1 Phase-Gated Development Workflow

1. **Select one phase.** The integration loop reads the roadmap and changed paths. Work outside the active phase is review-only. Unknown phase means `NOT READY` with Phase 0 as the next gate.
2. **P0 Foundation.** All domain loops review public contracts and fixtures. The gate checks crate/API, `SceneIngest`, `Backend::Binaural`, schema/Zig/frontend wiring, legacy compatibility, licensing, manifest coverage, and the offline suite.
3. **P1 Core spatial.** Loop `zpm0_WtiI6Y` is primary. The gate requires ITD, DTF, HOA, SOFA, trajectory, and LFE evidence before P2 work advances.
4. **P2 Externalization.** Loop `HqZTNO6vfrA` is primary. The gate requires EDC, IC(f), non-diotic reflections, loudness, latency, and zero audio-thread lock/allocation evidence before P3 work advances.
5. **P3 Personalization and UX.** Loop `RKawVBD_8hk` is primary. The gate requires min-phase, boost-cap, profile schema, 2-channel output, accessibility, and diagnostics evidence.
6. **Release close.** The integration loop rechecks all hard exits and records revision and commands. A blocked gate permits interface review only, not dependent feature proposals.

Every handoff names producer, consumer, schema or symbol, fixture, command, expected result, observed result, and blocker status. Domain loops suggest only within their ownership. The integration loop suggests only the smallest cross-layer action needed for the next gate.

## 2. Flagship 3-Mode Product Mission & Why Merula Surpasses Existing Systems

Merula targets an **all-round flagship Windows spatial binaural engine** with **instant `ITU-R BS.1770-5` loudness-matched 3-mode A/B switching**:
1. **Mode 1 — Reference Crossfeed**: CanOpener-grade zero-room-IR transparent crossfeed for zero-coloration stereo/mastering checks.
2. **Mode 2 — Dynamic Hybrid Spatial**: Unquantized 160-object Windows 3D spatial stream (games, Dolby Atmos media via MFT, upmixed PCM) rendered through Hybrid Path A (direct foreground objects) + Path B (3OA/4OA MagLS/BiMagLS bed/overflow) + Path C (physical SDN/FDN room aligned to listener room RDE) + 400 Hz 3DoF/6DoF head tracking.
3. **Mode 3 — Measured BRIR Control Room**: Impulcifer / Smyth A16-grade personal control-room BRIR WAV / `SingleRoomMIMOSRIR` SOFA 2.1 playback with optional head-tracking and seating-robust minimum-phase HpTF calibration.

### Concrete Deficiencies Surpassed Across All Four Market Camps
- **OS/Platform Closed Loops (Apple Spatial Audio, Windows Spatial Sound / Dolby Access, Sony 360VME)**: Apple locks out Windows, `.sofa`, and third-party headphones and risks iOS double-spatialization; Dolby Access consumer PHRTF shut down 2025-07-01 and SoundID Tools is authoring-only; Windows Spatial Sound renders only an ideal sphere (no distance/occlusion/reflections) and traditional APOs (SFX/MFX/EFX) cannot see raw 3D object coordinates; Sony 360VME locks 5 Sony headphone models behind dual fees and warns of static-listening motion sickness. **Merula captures raw 160-object `[f64; 3]` streams before speaker collapse and stays 100% open and offline.**
- **Commercial Virtual Monitoring (Smyth A16, Genelec Aural ID, dearVR, Waves Nx, Slate VSX, Sonarworks VM, APL Virtuoso, CanOpener)**: Dear Reality is discontinued/frozen (License Manager retired 2025-07-31); Sonarworks VM requires always-on internet; Genelec Aural ID lacks a DAW plugin and delayed Windows virtual audio; Slate VSX requires proprietary headphones; DAW master-bus plugins risk printing binaural processing into renders and never receive OS 3D objects. **Merula runs system-wide at WASAPI Exclusive `2.67 ms` / ASIO 2ch with zero cloud DRM and full open `.sofa`/BRIR interop.**
- **Windows Open-Source BRIR Chain (HeSuVi, Impulcifer, Equalizer APO)**: Trapped in static 7.1 speaker grids with fragile APO hooks, zero height/object metadata, and no head tracking (images collapse on head turn). **Merula keeps Impulcifer BRIR compatibility while elevating native 3D objects + 400 Hz tracking.**
- **Open-Source SDKs & Built-in `aom-roar` OBR**: Merula's pinned `aom-roar` (`b3051102`, upstream `v1.2.1`) `ObrImpl` has **no discrete object HRIR bypass** (forces every `ChannelBased` and `ObjectBased` input into fixed 3OA, hitting the `1.87 kHz` aliasing wall), **no `.sofa` loader or personalization** (3 hardcoded KU100 Rice-compressed profiles), **no dynamic room/SDN/FDN/RDE**, **no near-field DVF** (only omni collapse at `d < 0.1`), **no HpTF**, and **no 6DoF**. Treat `aom-roar` OBR strictly as an optional baseline reference, never the target ceiling.

## 3. Hard Mathematical, Psychoacoustic & Real-Time Invariants

1. **Spatial Aliasing Ceiling**: Order-$N$ HOA aliases above $f_{\text{alias}} = N \cdot 624\text{ Hz}$ (`3OA = 1872 Hz`, `4OA = 2496 Hz`). Keep top-$K$ dynamic, foreground, near-field, dialogue, and transient objects on **Path A (discrete HRIR/ITD)**; route beds and diffuse/overflow far-field objects to **Path B (3OA/4OA AmbiX MagLS/BiMagLS + diffuse-field covariance constraint)** for an $O((N+1)^2)$ CPU cap.
2. **SH Convention & Coordinate Discipline**: Standardize internally on **AmbiX (`ACN` + `SN3D`)**, azimuth `0 deg` front, `+left` (CCW), elevation `+up`. Enforce explicit $c_{nm}^{\text{N3D}} = \sqrt{2n+1}\,c_{nm}^{\text{SN3D}}$ at any MPEG-H / N3D boundary; never silently mix `SN3D`, `N3D`, or `FuMa`. Preserve raw `ISpatialAudioClient` `[f64; 3]` radius and negative height in `SceneIngest` before mapping to listener coordinates with verified `z-x-y` quaternion rotation.
3. **Low-Frequency Fine-Structure ITD Down to `31.5 Hz`**: Per `Năstasă (2022)` (`acoustics-kb ID=187`), binaural headphone listeners reliably localize 1-octave pink noise down to `31.5 Hz` via fine-structure ITD/IPD (`MAITD ≈ 50-77 µs`, `MAA <= 10 deg`). **Never mono-sum spatialized objects or HOA below `120-200 Hz`.** Target **`< 20 µs` ITD precision across `31.5-1500 Hz`** using decoupled minimum-phase HRIR + head-width scalable Kuhn/Aaronson-Hartmann ITD with Lagrange/Thiran/Farrow fractional delay.
4. **Zero-Comb Motion & Spherical Upsampling**: Factor $H(\Omega,\omega) \approx H_{\min}(\Omega,\omega)\,e^{-j\omega\tau(\Omega)}$ before spherical barycentric/SH interpolation so moving trajectories never produce HF comb notches or zipper artifacts. Upsample sparse HRTF grids offline/at load via **SUpDEq / MC-TA** (or one-step Tikhonov/TSVD regularization on open bottom-cone grids to prevent `cond(Y) ~ 1e5` blow-up). For `d < 1.0 m`, apply Spagnol (2017) low-order parametric DVF biquads to synthesize near-field ILD enhancement without corrupting ITD.
5. **Strict LFE Non-Spatial Bypass**: Discrete `.1` LFE carries zero directional HRIR/BRIR/SDN/FDN processing and weight `G_LFE = 0` in `ITU-R BS.1770-5` loudness calculation (side surrounds `60-120 deg, |el| < 30 deg` use `G_i = 1.41`; rear surrounds and heights `|el| >= 30 deg` use `G_i = 1.00`).
6. **Externalization Physics (Path C 3-Track Split)**:
   - **Direct track**: Preserve `>= 1 ERB` spectral detail (`Hassager et al. 2016`) and apply spherical frontal attenuation (`arXiv:2612.06005`) to protect frontal dialogue DRR.
   - **Early reflections (`0-50 ms`)**: Object/virtual-speaker-driven 1st-order physical **SDN** (De Sena 2015) generating **binaural, non-diotic** short-term ILD/IC fluctuations (`Best et al. 2020`; `Catic et al. 2015` — essential for `0 deg` frontal externalization).
   - **Late diffuse tail (`> 30-60 ms` small-room mixing time, `Neidhardt et al. 2022`)**: 4-8 delay-line colorless optimized FDN (Dal Santo 2025) or Dark Velvet Noise (Fagerström 2024) matching natural diffuse-field interaural coherence $\mathrm{IC}(f) \approx \mathrm{sinc}(2\pi f d_{\text{ear}}/c)$ with seamless Schroeder EDC across $t_m$ and real-room RDE alignment (`Werner 2016`).
7. **Orthogonal DTF & Seating-Robust Minimum-Phase HpTF**:
   - All engine HRTFs MUST be diffuse-field equalized (**`DTF = HRTF / CTF`**) to prevent `2-4 kHz` double-filtering coloration.
   - Recognize **ITU-T Type 4.3 (`B&K 5128`) vs Type 3.3 (`GRAS 45CA/711`)** impedance divergence (up to `10 dB < 100 Hz`, `30 dB > 6 kHz`, `Olive 2024`/`Olive & Clark 2025`). Pure DF ranks dead last (`17.96` vs Harman `65.69`), while `28%` of listeners prefer **`DFMod`** (`5128 DF + 6.4 dB @125 Hz - 1.4 dB @2.5 kHz`), so always expose bass/treble shelf trim.
   - **L0 calibration**: AutoEq (MIT) profiles with **`<= 6 dB` boost cap**, **`> 10 kHz` heavy smoothing** (seating variance reaches `10-15 dB`), plus 1-8 kHz perceptual ear-canal/L-R sweep.
   - **L1 calibration (in-ear mics)**: Average **5 reseatings per ear**, compute `mu + k*sigma` upper-envelope + **`1/2`-oct smoothing** + high-shelf regularized **minimum-phase** inverse FIR (Hilbert FFT `>= 8x` window, **strictly zero pre-echo**, `DRC ID=5`).
8. **AES69-2022 SOFA 2.1 Completeness**: Parse `Conventions` (`SimpleFreeFieldHRIR`, `MultiSpeakerBRIR`, `SingleRoomMIMOSRIR`), `SourcePosition:Type` (`spherical` vs `cartesian`), `ListenerView`/`ListenerUp`, `Data.SamplingRate` (true resampling + proportional delay scaling), and **`Data.Delay`** (`[I,R]` or `[M,R]` in samples — omitting breaks ITD).
9. **Output Headroom & Real-Time Audio Safety**: Enforce **`4x` oversampled True Peak `<= -1.0 dBTP`**, `BS.1770-5` loudness parity across all 3 monitoring modes, `< 10-20 ms` motion-to-sound head-tracking latency, and **strictly zero heap allocations, mutex locks, syscalls, or file/network I/O on the audio callback thread** (all SOFA/BRIR/EQ/FIR reloads happen off-thread and swap via lock-free atomic handles with smooth crossfade).

## 4. Explicit Anti-Patterns, Debunked Dead-Ends & Apache-2.0 Licensing Redlines

- **FORBIDDEN — Consumer Smartphone Photogrammetry -> BEM HRTF**: Falsified in double-blind localization tests (`Pirard, Picinali & Poole 2026`, `arXiv:2603.24104` & `arXiv:2606.30114`): 72-photo Apple Object Capture meshes corrupt pinna concha/helix notches (`1.65 mm` landmark error shifts 1st notch `2.6%`), yielding median-plane elevation correlation $r \to 0$ — **worse than a random unfamiliar human HRTF ($r = 0.325$)**.
- **FORBIDDEN — KEMAR as Golden Default HRTF**: Same 2026 trials showed KEMAR median-plane elevation correlation $r = 0.039$ ($p = 1$, near-chance), losing to random human HRTFs. Use **multi-human SADIE II (`H3-H20`, Apache-2.0) + 2-minute Bayesian A/B selection** instead.
- **FORBIDDEN — Unregularized Direct HpTF Inversion or Excess-Phase Inversion**: Inverting deep seating-dependent HF notches creates harsh peaks; inverting excess-phase produces audible transient **pre-echo**. Always use regularized minimum-phase inversion.
- **FORBIDDEN — Collapsing Foreground Objects to 3OA HOA or 7.1.4 Grid**: Never route native dynamic objects through `Backend::Lsac` (7.1.4 static FIR) or `aom-roar` 3OA-only OBR.
- **FORBIDDEN — Real-Time Neural Inference on Audio Callback**: Neural upsamplers like SPARO (`arXiv:2610.20400`) belong strictly in offline/load-time sparse-grid baking into compact LUT/IIR tables, never in real-time audio blocks.
- **FORBIDDEN — Unverified Preprint Contradiction Claims**: Do not cite `arXiv:2612.06005v1` prose claiming a stimulus preferred 3OA over 7OA (contradicts its own §5.1 data showing Drama preferred 7OA at `79%`, $p = .03$).
- **STRICT APACHE-2.0 LICENSING REDLINES**:
  - **ALLOWED default/bundled**: `SADIE II v2-2` (**Apache-2.0** — primary default), `HUTUBS` (**CC BY 4.0** with attribution), `AutoEq` (**MIT**), pure Rust crates (`rustfft = "=6.4.1"`, `realfft = "=3.5.1"`, `sofar`, `fft-convolver`, `rubato`, `pulp`), `VISR` (**ISC**), `SAF` core (**ISC** only — **NEVER** enable `saf_tracker`/`saf_hades` GPLv2 or FFTW).
  - **OPTIONAL user external load only (NEVER bundle in repo/release)**: `SONICOM Extended` (**UNRESOLVED CONFLICT**: `arXiv:2507.05053v2` claims MIT while `ecosystem.sonicom.eu` #3/#17/#20/#94 state `All rights reserved` — **DO NOT BUNDLE**), `ARI` (`CC BY-SA 4.0`), `CIPIC` (custom UC Regents), `KU100 TH Köln` mirror conflicts (use SADIE II D1 Apache-2.0 instead).
  - **STRICTLY FORBIDDEN to bundle/link/vendor in Apache-2.0 core**: `FABIAN` (`CC BY-NC-SA 4.0`), `SPARTA` / `IEM` / `SAM` (`GPL-3.0`), `Mesh2HRTF` (`EUPL v1.2`).

## 5. Exact Merula Codebase Extension Seams & Guardrails

- **New Core Crate**: `modules/binaural-renderer` (`nsp-binaural`, pure Apache-2.0 Rust Edition 2024, pinned toolchain `1.97.1-x86_64-pc-windows-gnullvm`).
- **Croksor Integration (`modules/croksor`)**:
  - Extract renderer-agnostic `SceneIngest` / `DecodedBlock` from `modules/croksor/src/packet.rs` (preserving raw `[f64; 3]` objects, `CompactStorage` slots, discontinuity lease flags, 12-ch/17-ch beds, and `NSPO` object telemetry).
  - Wire first-class `Backend::Binaural(BinauralEngine)` in `modules/croksor/src/render/backend.rs` outputting 2.0 stereo into preallocated `output_pool::Block` and existing `output_processing::Processor` (`EqState` SoA biquads, 65,536-tap zero-latency UPOLS `ConvolverBank` in `src/dsp/convolution.rs`, 4x true-peak limiter, `TestSignalGenerator`, `Loudness`).
  - Register any new C ABI exports in `modules/croksor/abi-exports.json` (verified by `test_abi_exports.py`).
- **Schema & Scheduler (`contracts/output-layouts.json`, `modules/zig-scheduler`)**:
  - Support `binaural` renderer/config parallel to legacy `lsac` without breaking existing `roar`, `lira`, or `lsac` contracts.
  - Lift `outputProcessing` `minItems: 8` -> `2` in `playback.schema.json` + `desktop_playback.zig` / `output_processing.zig` so 2-ch stereo EQ & UPOLS FIR work across **both WASAPI Exclusive (`2.67 ms` / 128f @ 48 kHz) and ASIO 2ch**.
- **Frontend & Observatory (`modules/visualization-frontend`)**:
  - `configuration.js` (lift `outputBackend !== 'wasapi'` convolution gate at L2116; add `binaural` renderer alongside `['roar', 'lira']` at L2089; preserve live vs structural classification in `configuration-model.js` and EN/ZH keys in `i18n-messages.js`).
  - Observatory (`index.html`, `app.js`, `listener-follow.js`, `view-camera.js`): show active binaural mode/HRTF/room/tracker state in `#signalPath`, feed live head-pose into WebGL2 viewport, render 2-ch meters and Binaspect-style ITD/ILD/IC/SE diagnostics.
- **Repository Hygiene & CI Guardrails**:
  - Reference specs live in `docs/binaural/` (`RESEARCH-REPORT.md`, `ARCHITECTURE.md`, `FOUNDATION-HANDOFF.md`, `STITCH-LOOP-GUIDE.md`).
  - Never modify vendored exclusions (`modules/inferno-windows/`, `modules/media-foundation/decoder/vendor/`, `modules/audio-backends/third_party/`, `modules/freesurround/vendor/`) or strip `.patch` formatting.
  - Any added/modified tracked file MUST update LF-normalized SHA-256 hashes in `docs/core-source-manifest.json` (`python tools/ci/Verify-Candidate.py`) and pass `python tools/Check-MarkdownEncoding.py .`, `Lint-Windows.ps1`, and `Test-Candidate.ps1`.

## 6. Verification & Stitch Reporting Discipline

Every loop report starts with `phase`, `owner`, `changed_paths`, `handoffs`, `commands`, `expected`, `observed`, `blockers`, and `next_gate`. Use one gate state per phase: `PASS`, `BLOCKED`, or `NOT READY`. Do not report downstream work as ready while an earlier hard exit is blocked.

- **Silent Offline Harnesses ONLY**: Execute all DSP checks via silent offline render harnesses (`cargo test`, offline Croksor/binaural fixtures, deterministic synthetic pose traces, offline Node/JS tests). **NEVER play test signals through physical speakers or headphones, and NEVER alter Windows audio device defaults, drivers, or services.**
- **Mandatory Quantitative Regression Gates**:
  1. **Staggered Signed Impulses**: Excite every active object/bed/HOA slot with signed, time-staggered impulses; verify partitioned convolution vs direct FIR error `< -110 dB`, zero NaN/Inf/DC offset, and strictly zero LFE directional leakage.
  2. **ITD / Spectral / Motion Checks**: `31.5-1500 Hz` ITD error `< 20 µs` (no LF mono-summing); stationary & moving trajectory sweeps free of HF comb-filter notches and zipper discontinuities; `DTF` diffuse-field flatness checked across `2-4 kHz` (no double-filtering bump); `ACN/SN3D <-> N3D` round-trip exact within float tolerance.
  3. **Room / Externalization / Head-Tracking Checks**: Early reflections non-diotic (`0-50 ms`); late tail matches `IC(f) ≈ sinc(2*pi*f*d_ear/c)` above `500-700 Hz`; seamless Schroeder EDC across `30-60 ms` mixing time; deterministic pose-trace quaternion updates with zero audio-thread allocation/lock.
  4. **HpTF & Headroom Checks**: Minimum-phase inverse FIR strictly zero pre-echo before `t = 0`; boost cap `<= 6 dB` and `> 10 kHz` smoothing enforced in L0; `ITU-R BS.1770-5` loudness matched across all 3 modes (`G_LFE = 0`); `4x` oversampled True Peak `<= -1.0 dBTP`.
- **Reporting Rules**:
  - Dedupe every candidate finding against open, resolved, and dismissed insights before proposing anything new.
  - Cite exact git revision, file path/symbol or view, fixture parameters (sample rate, block size, mode, HRTF/SOFA, target), analysis window, noise floor, and expected versus observed numbers.
  - Clearly separate measured objective defects from psychoacoustic/audibility claims, and label simulated/offline runs versus unavailable hardware measurements.
  - **Suggest changes only.**

````

---

## 4. CLI Inspection & Maintenance Commands

> **Windows PowerShell 5.1 Rule**: Always invoke `& stitch.cmd ...` (never bare `stitch`) and pass `-w 4d0ccbd6-7588-4d62-97b1-4ef01c1df141` explicitly so neither `./.stitch.json` nor `~/.stitch.json` is mutated.

### Read & Triage Commands

```powershell
$ws = "4d0ccbd6-7588-4d62-97b1-4ef01c1df141"

# Inspect workspace metadata and priority groups
& stitch.cmd get workspace $ws --json

# List all 9 loops (4 Binaural Spatial Engine + 5 starter loops)
& stitch.cmd find loops -w $ws --json

# Inspect the authoritative master skill
& stitch.cmd get skill merula-binaural-architecture -w $ws --json

# Triage active insights and solutions generated by the loops
& stitch.cmd find insights -w $ws --json
& stitch.cmd find solutions -w $ws --json

# Materialize cross-loop wiki into a scratch directory outside git (optional)
& stitch.cmd wiki generate -w $ws --output "$env:TEMP\merula-stitch-wiki"
```

### Safe Mutation Pattern on Windows (Avoid `cmd.exe` Quoting & 8 KB Limit)

When updating the Master Skill or loop descriptions with multi-KB Markdown, quotes, or Unicode (`µs`, `≈`), avoid passing raw JSON through `cmd.exe` (`stitch.cmd`). Invoke the Node entrypoint directly via Python `subprocess.run` with `--dry-run` first:

```powershell
@'
import json, subprocess, sys
stitch_js = r"C:\Users\yzh13\AppData\Local\Programs\nodejs\node_modules\@google\stitch\dist\stitch.js"
ws = "4d0ccbd6-7588-4d62-97b1-4ef01c1df141"
payload = {"id": "merula-binaural-architecture", "description": "...", "content": "..."}
r = subprocess.run(["node", stitch_js, "create", "skill", "-w", ws, "--dry-run", "--json", json.dumps(payload)], capture_output=True, text=True)
print(r.returncode, r.stdout, r.stderr)
'@ | python -
```

---

## 5. How the Coding Agent & Stitch Loops Collaborate

The local specification package under `docs/binaural/` and the live Stitch workspace form a phase-gated quality loop.

1. **Foundation implementation (coding agent -> `main`)**
   - Read `RESEARCH-REPORT.md`, `ARCHITECTURE.md`, and `FOUNDATION-HANDOFF.md` before selecting one active phase.
   - Implement Phase 0, then advance only after the integration Loop reports `PASS`. Apply the same rule to Phases 1, 2, and 3.
   - Keep `docs/core-source-manifest.json` synchronized and run the documented encoding, lint, build, and offline contract checks.
2. **Continuous auditing (Stitch Loops -> insights and suggestions)**
   - `zpm0_WtiI6Y` is primary in Phase 1 and reviews the other phase handoffs.
   - `HqZTNO6vfrA` is primary in Phase 2 and reviews the other phase handoffs.
   - `RKawVBD_8hk` is primary in Phase 3 and reviews the other phase handoffs.
   - `IVUmqCctgM0` selects the active phase, checks cross-loop evidence, deduplicates findings, and emits one gate state per phase.
   - All four loops remain in `CREATE_SUGGESTIONS` mode and use silent offline verification only. No loop plays test audio through hardware.
3. **Triage and feedback (human or coding agent <- Stitch)**
   - Review `find insights` and `find solutions`, then group findings by phase and handoff instead of by Loop alone.
   - Resolve the current gate blocker first. Add an offline regression test with each accepted fix and refresh `merula-binaural-architecture` when a contract changes.

The standard report fields are `phase`, `owner`, `changed_paths`, `handoffs`, `commands`, `expected`, `observed`, `blockers`, and `next_gate`. A downstream Loop may review an interface while a gate is blocked, but it should not propose dependent feature work.
