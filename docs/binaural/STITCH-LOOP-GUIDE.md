# Merula Binaural Spatial Engine — Stitch Loops, Skills and sources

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

### Associated skills and sources

Each project Loop has two native associations in [Stitch Skills](https://stitch.google.com/loop/creep-crow/merula/skills). The shared `merula-binaural-architecture` skill applies to all four. Each dedicated skill applies to exactly one Loop. Follow a Loop link below to inspect its **Skills** tab.

| Loop | Dedicated skill | Evidence to hand off |
|---|---|---|
| [Loop 1 · zpm0_WtiI6Y](https://stitch.google.com/loop/creep-crow/merula/loops/hybrid-binaural-spatial-rendering-localization-accuracy-for-creep-crowmerula-only?loopTab=skills) | `merula-binaural-spatial` | Scene, SOFA, spatial impulses and motion. T1–T5, T6 spatial and G1–G5. |
| [Loop 2 · HqZTNO6vfrA](https://stitch.google.com/loop/creep-crow/merula/loops/dynamic-externalization-room-alignment-low-latency-head-tracking-for-creep-crowmerula?loopTab=skills) | `merula-binaural-room-tracking` | Modes, pose and room response. T6 tail, T8 mode switches, T9 handoff and G6–G8. |
| [Loop 3 · RKawVBD_8hk](https://stitch.google.com/loop/creep-crow/merula/loops/hrtf-personalization-robust-hptf-calibration-binaural-ux-for-creep-crowmerula?loopTab=skills) | `merula-binaural-calibration-ux` | Profiles, calibration and accessibility. T7, T8 output, G5, G7 and G9. |
| [Loop 4 · IVUmqCctgM0](https://stitch.google.com/loop/creep-crow/merula/loops/cross-layer-binaural-integration-and-phase-gate-readiness-for-creep-crowmerula-only?loopTab=skills) | `merula-binaural-phase-gates` | Phase exits, including T1–T9 and G1–G9 coverage, legacy paths and unresolved evidence. |

[Context → Files](https://stitch.google.com/loop/creep-crow/merula/context?contextTab=files) contains a copy of each source. The Loop descriptions and skills identify both the Context records and repository paths. Compare the relevant sections at the reviewed revision and cite the copy used. Distinguish roadmap targets, measured results and missing evidence. Use the live associations for routing when an earlier guide snapshot differs.

| Repository file | Stitch Context ID | Use |
|---|---|---|
| [RESEARCH-REPORT.md](./RESEARCH-REPORT.md) | `4ecdd623-00a0-4ceb-9bca-d3b687b22c5d` | Research evidence, licensing and unresolved claims |
| [ARCHITECTURE.md](./ARCHITECTURE.md) | `ca54e6ac-d58b-4279-b16b-06829495afb1` | Signal path, G1–G9 and listening protocol |
| [FOUNDATION-HANDOFF.md](./FOUNDATION-HANDOFF.md) | `89722972-420f-497b-b855-27381f978a64` | Phase exits, integration points and T1–T9 |
| [STITCH-LOOP-GUIDE.md](./STITCH-LOOP-GUIDE.md) | `ce883690-0616-4c77-8b9e-08f15c52f274` | Ownership, associations and reporting |
| [PHASE0-AUDIT-AND-SOTA-UPGRADE.md](./PHASE0-AUDIT-AND-SOTA-UPGRADE.md) | `daa4aa9f-1b2f-4e18-b351-29a462003047` | Historical failures, §4 phase upgrades and §6 open questions |
| [VALIDATION.md](./VALIDATION.md) | `4a781b0f-458c-4f05-a1e0-8f7b42046dbc` | Current build evidence and missing measurements |
| [UPSTREAM-3BRANCH-AUDIT.md](./UPSTREAM-3BRANCH-AUDIT.md) | `b822a3d8-2d99-488d-90ff-2f9f4d4b86c3` | Upstream 3-branch (`alpha-dev`/`OBR`/`hoa-object`) full-stack audit, phased borrows and anti-traps |

### Summary Matrix

| # | Loop ID | Phase role | Exclusive scope | Handoff |
|---|---|---|---|---|
| **Loop 1** | `zpm0_WtiI6Y` | **Phase 1 primary** | `SceneIngest`/`SceneFrame`; core SOFA and `Data.Delay`; Path A DTF/ITD and DVF; Path B AmbiX; coordinates; LFE. | Handoff `SceneFrame`, HRTF/SOFA and HOA reports, and offline fixtures. |
| **Loop 2** | `HqZTNO6vfrA` | **Phase 2 primary** | Path C, crossfeed, three modes, RDE, SDN, FDN/DVN, 400 Hz head tracking, latency, and OS double-spatialization detection. | Handoff `RoomProfile`, mode/loudness contracts, pose timing, traces, and EDC/IC(f). |
| **Loop 3** | `RKawVBD_8hk` | **Phase 3 primary** | L0/L1 HpTF, min-phase inversion, HRTF selection, user-facing `.sofa` profiles, 2-channel WASAPI/ASIO calibration, and Observatory diagnostics. | Handoff calibration schemas and fixtures, output compatibility, selection evidence, and accessibility results. Core SOFA parsing stays with Loop 1. |
| **Loop 4** | `IVUmqCctgM0` | **All phase gates** | Cross-layer phase selection, handoff integrity, evidence completeness, compatibility, manifest, licensing, and release readiness. | Consumes the three domain reports and emits one `PASS`, `BLOCKED`, or `NOT READY` state per phase. |

**Phase 3 review scope in this repository.** Follow [the P3 plan](./FOUNDATION-HANDOFF.md#7-phase-3-分段实施计划) and [the 5128 reference transform](./ARCHITECTURE.md#421-用-5128-数据代替用户实测) when interpreting the Loop snapshots below. Check model-based calibration against independent measurements of the same headphone model. The five-fit test applies to optional personal L1 calibration. Check that custom SOFA imports keep calibration references separate from listener candidates and that the wizard verifies localization on held-out directions.

### Loop definitions

#### Loop 1 — `zpm0_WtiI6Y`

- Immutable objective — Hybrid Binaural Spatial Rendering & Localization Accuracy for creep-crow/Merula only. Preserve unquantized 3D object coordinates, low-frequency ITD, spectral DTF accuracy, and LFE isolation through hybrid direct-object and Ambisonic binaural rendering.
- Dedicated skill — `merula-binaural-spatial`

Only creep-crow/Merula. Use merula-binaural-spatial with merula-binaural-architecture. Read docs/binaural/ and matching Context records (STITCH-LOOP-GUIDE.md ce883690-0616-4c77-8b9e-08f15c52f274, FOUNDATION-HANDOFF.md 89722972-420f-497b-b855-27381f978a64, RESEARCH-REPORT.md 4ecdd623-00a0-4ceb-9bca-d3b687b22c5d, ARCHITECTURE.md ca54e6ac-d58b-4279-b16b-06829495afb1, PHASE0-AUDIT-AND-SOTA-UPGRADE.md daa4aa9f-1b2f-4e18-b351-29a462003047, VALIDATION.md 4a781b0f-458c-4f05-a1e0-8f7b42046dbc, UPSTREAM-3BRANCH-AUDIT.md b822a3d8-2d99-488d-90ff-2f9f4d4b86c3). Audit §4.2, T1–T6, G1–G5 and P1 upstream borrows. Check 1 ERB power per ear for G4 and 13 integrated diffuse bands for G5. Keep individual tone losses as diagnostics. Own the dry A/B renderer, SOFA, fractional ITD, DVF, HOA, covariances, motion, 10-in-11 holdout and LFE rotation invariance. Check 160 objects plus 17 beds in under 2 ms per 480 frames. Verify at the checked repository SHA and use VALIDATION.md for evidence. Respect phase dependencies. Review only consumed interfaces outside the active phase. Record commands, fixture, threshold, observed result, blockers and next owner. Deduplicate by root cause. Silent offline tests and suggestions only. Never play through hardware.

#### Loop 2 — `HqZTNO6vfrA`

- Immutable objective — Dynamic Externalization, Room Alignment & Low-Latency Head Tracking for creep-crow/Merula only. Deliver credible out-of-head localization, real-room acoustic alignment, equal-loudness three-mode monitoring, and lock-free sub-20 ms head tracking without comb-filter coloration or double spatialization.
- Dedicated skill — `merula-binaural-room-tracking`

Only creep-crow/Merula. Use merula-binaural-room-tracking with merula-binaural-architecture. Read docs/binaural/ and matching Context records (STITCH-LOOP-GUIDE.md ce883690-0616-4c77-8b9e-08f15c52f274, FOUNDATION-HANDOFF.md 89722972-420f-497b-b855-27381f978a64, RESEARCH-REPORT.md 4ecdd623-00a0-4ceb-9bca-d3b687b22c5d, ARCHITECTURE.md ca54e6ac-d58b-4279-b16b-06829495afb1, PHASE0-AUDIT-AND-SOTA-UPGRADE.md daa4aa9f-1b2f-4e18-b351-29a462003047, VALIDATION.md 4a781b0f-458c-4f05-a1e0-8f7b42046dbc, UPSTREAM-3BRANCH-AUDIT.md b822a3d8-2d99-488d-90ff-2f9f4d4b86c3). Audit §4.3, T6/T8/T9, G6–G8 and P2 upstream borrows. Own world-space DRR, six-wall SDN, 8–16 line FDN and DVN, 64/512/4096 BRIR, 400 Hz pose (smooth timeout, no 1° deadzone), ASIO/WASAPI drain fixtures and Win11 endpoint checks. Require motion-to-sound below 15 ms. Verify at the checked repository SHA and use VALIDATION.md for evidence. Respect phase dependencies. Review only consumed interfaces outside the active phase. Record commands, fixture, threshold, observed result, blockers and next owner. Deduplicate by root cause. Silent offline tests and suggestions only. Never play through hardware.

#### Loop 3 — `RKawVBD_8hk`

- Immutable objective — HRTF Personalization, Robust HpTF Calibration & Binaural UX for creep-crow/Merula only. Deliver seating-robust minimum-phase headphone calibration, evidence-based multi-human HRTF personalization, open SOFA import, 2-channel WASAPI Exclusive and ASIO output calibration, and live WebGL2 binaural diagnostics.
- Dedicated skill — `merula-binaural-calibration-ux`

Only creep-crow/Merula. Use merula-binaural-calibration-ux with merula-binaural-architecture. Read docs/binaural/ and matching Context records (STITCH-LOOP-GUIDE.md ce883690-0616-4c77-8b9e-08f15c52f274, FOUNDATION-HANDOFF.md 89722972-420f-497b-b855-27381f978a64, RESEARCH-REPORT.md 4ecdd623-00a0-4ceb-9bca-d3b687b22c5d, ARCHITECTURE.md ca54e6ac-d58b-4279-b16b-06829495afb1, PHASE0-AUDIT-AND-SOTA-UPGRADE.md daa4aa9f-1b2f-4e18-b351-29a462003047, VALIDATION.md 4a781b0f-458c-4f05-a1e0-8f7b42046dbc, UPSTREAM-3BRANCH-AUDIT.md b822a3d8-2d99-488d-90ff-2f9f4d4b86c3). Audit §4.4, T7–T8, G5/G7/G9 and P3 UX borrows. Own five-fit HpTF, 6–8 comparisons, 10 Hz Binaspect with −35 dBFS gating, stereo controls, OutputDrafts/JSON safety, validate-binaural CLI, 0–4OA hoaInput telemetry, EN/ZH accessibility and listening evidence. Verify at the checked repository SHA and use VALIDATION.md for evidence. Respect phase dependencies. Review only consumed interfaces outside the active phase. Record commands, fixture, threshold, observed result, blockers and next owner. Deduplicate by root cause. Silent offline tests and suggestions only. Never play through hardware.

#### Loop 4 — `IVUmqCctgM0`

- Immutable objective — Cross-Layer Binaural Integration and Phase-Gate Readiness for creep-crow/Merula only.
- Dedicated skill — `merula-binaural-phase-gates`

Only creep-crow/Merula. Use merula-binaural-phase-gates with merula-binaural-architecture. Read docs/binaural/ and matching Context records (STITCH-LOOP-GUIDE.md ce883690-0616-4c77-8b9e-08f15c52f274, FOUNDATION-HANDOFF.md 89722972-420f-497b-b855-27381f978a64, RESEARCH-REPORT.md 4ecdd623-00a0-4ceb-9bca-d3b687b22c5d, ARCHITECTURE.md ca54e6ac-d58b-4279-b16b-06829495afb1, PHASE0-AUDIT-AND-SOTA-UPGRADE.md daa4aa9f-1b2f-4e18-b351-29a462003047, VALIDATION.md 4a781b0f-458c-4f05-a1e0-8f7b42046dbc, UPSTREAM-3BRANCH-AUDIT.md b822a3d8-2d99-488d-90ff-2f9f4d4b86c3). Audit §§4.1, 4.5, 6 and phased upstream guardrails. Own P0 and all exits, including AppX identity, config precision/locks, AoIP locks/diagnostics, ROAR 1.2.1 OLR (no obr.patch), PCM cadence reset, P2 AES67 ASRC guardrails, ABI, 17 beds, hot stack below 16 KiB, reload failures, profile handles, legacy paths, rights, lint, suite All and manifest. Verify at the checked repository SHA and use VALIDATION.md for evidence. Respect phase dependencies. Review only consumed interfaces outside the active phase. Record commands, fixture, threshold, observed result, blockers and next owner. Deduplicate by root cause. Silent offline tests and suggestions only. Never play through hardware.

The other workspace Loops retain their original settings. The four project Loops share the workspace, group and autonomy level listed above.

## 3. Workspace skills

The following blocks mirror the shared skill and four dedicated skills. Use each heading as the skill ID. Compare the text after normalizing LF and surrounding blank lines.

### `merula-binaural-architecture`

Use for the four creep-crow/Merula binaural Loops. Compare all seven sources, select the dedicated skill, and check phased DSP, upstream guardrails, licensing and silent offline evidence.

````markdown
# Merula binaural architecture and gates

Apply to the four project Loops in the Binaural Spatial Engine group only. Keep their immutable objectives and CREATE_SUGGESTIONS scope. The integration reviewer checks the phase exits. The domain reviewer owns the corresponding signal path.

## Sources and scope

Read the following seven Context records, compare the repository files at the checked SHA and cite the relevant sections. Audit §4.1–4.5 assigns the work and §6 records open questions. Architecture §§2–8 sets the current gates. Handoff §§1–5 maps the interfaces, T1–T9, upstream phased borrows (§1.5) and commands. UPSTREAM-3BRANCH-AUDIT.md documents verified findings and anti-traps from upstream `alpha-dev`, `OBR` and `codex/experimental-hoa-object-ingress`. The research report is background and the audit describes a historical checkout. Read VALIDATION.md as evidence for the identified build only. A stale or conflicting source needs a new measurement.

- `docs/binaural/STITCH-LOOP-GUIDE.md` — Context `ce883690-0616-4c77-8b9e-08f15c52f274`
- `docs/binaural/FOUNDATION-HANDOFF.md` — Context `89722972-420f-497b-b855-27381f978a64`
- `docs/binaural/RESEARCH-REPORT.md` — Context `4ecdd623-00a0-4ceb-9bca-d3b687b22c5d`
- `docs/binaural/ARCHITECTURE.md` — Context `ca54e6ac-d58b-4279-b16b-06829495afb1`
- `docs/binaural/PHASE0-AUDIT-AND-SOTA-UPGRADE.md` — Context `daa4aa9f-1b2f-4e18-b351-29a462003047`
- `docs/binaural/VALIDATION.md` — Context `4a781b0f-458c-4f05-a1e0-8f7b42046dbc`
- `docs/binaural/UPSTREAM-3BRANCH-AUDIT.md` — Context `b822a3d8-2d99-488d-90ff-2f9f4d4b86c3`

Work only in `creep-crow/Merula`, use silent offline tests, and issue suggestions only. Never play audio, deploy builds or change devices, services or defaults. Use ARCHITECTURE §7.3 to separate engineering limits from diagnostics. Review the earliest unverified exit first. Outside your active phase, check interfaces and regressions only. When asked to audit a P1 candidate after P0, verify P1 and its handoff even when release-only listening evidence is pending. Do not advance a blocked predecessor.

## Shared checks

Compare test results with an independent oracle. Record the revision, owner, affected files and symbols, command, fixture, input and output contract, rate, channel order, block size, seed, tolerance, observed value and next handoff. State whether a result is measured, simulated or missing. Separate reproducible failures from listening claims. Search existing open, resolved and dismissed insights by root cause. Do not duplicate earlier diagnoses or treat future plans as current defects.

## Owners

- `zpm0_WtiI6Y` → `merula-binaural-spatial`. Audit §4.2, T1–T6, G1–G5 and P1 upstream borrows. Check 1 ERB power per ear for G4 and 13 integrated diffuse bands for G5. Keep individual tone losses as diagnostics. Own the dry A/B renderer, SOFA, fractional ITD, DVF, HOA, covariances, motion, 10-in-11 holdout and LFE rotation invariance. Check 160 objects plus 17 beds in under 2 ms per 480 frames.
- `HqZTNO6vfrA` → `merula-binaural-room-tracking`. Audit §4.3, T6/T8/T9, G6–G8 and P2 upstream borrows. Own world-space DRR, six-wall SDN, 8–16 line FDN and DVN, 64/512/4096 BRIR, 400 Hz pose (no 10 ms whip-back or 1° deadzone), ASIO/WASAPI drain fixtures and Win11 endpoint checks. Require motion-to-sound below 15 ms.
- `RKawVBD_8hk` → `merula-binaural-calibration-ux`. Audit §4.4, T7–T8, G5/G7/G9 and P3 UX borrows. Own five-fit HpTF, 6–8 comparisons, 10 Hz Binaspect with −35 dBFS gating, stereo controls, OutputDrafts/JSON safety, validate-binaural CLI, 0–4OA hoaInput telemetry, EN/ZH accessibility and listening evidence.
- `IVUmqCctgM0` → `merula-binaural-phase-gates`. Audit §§4.1, 4.5, 6 and phased upstream guardrails. Own P0 and all exits, including AppX identity, config precision/locks, AoIP locks/diagnostics, ROAR 1.2.1 OLR (excluding obr.patch), PCM cadence reset, P2 AES67 ASRC guardrails, ABI, 17 beds, hot stack below 16 KiB, reload failures, profile handles, legacy paths, rights, lint, suite All and manifest.

## Contracts that survive every phase

- At P0 keep raw Windows XYZ, preserve source leases, generations, gain applied once, 17 native bed identities plus distinct PCM metadata, input telemetry and strict LFE bypass. Separate the stereo output from a 7.1.4 input preset. Keep speaker paths, LSAC, compact mode, WASAPI and ASIO usable. Require same-handle file checks, all-or-nothing reload on failure, no hot-path allocation, deallocation, wait or I/O, static hot chain below 16 KiB and cross-layer negative tests. P0 platform maintenance adds Win11 AppX paired identity (`ef34866`, keeping 0 dB default instead of hardcoded −10 dB), lossless config document/lock safety preserving `parseConfined`/`module_guard`/v4 live reload, and `aoip_resident` dual locks plus clipping/`first_error`/slow-flow diagnostics.
- At P1 require real, labelled SOFA axes (fixing upstream `ListenerUp` Cartesian bug), normalized receiver order (including `ARI <= 1.1.0`), signed/fractional delays, solid-angle DTF, regularized SUpDEq/MCA, continuous fractional ITD and a first-order near-field shelf. Keep direct objects separate from real 16/25-channel AmbiX beds and overflow. Check order-aware MagLS-PC and ear-aligned BiMagLS (rejecting upstream unregularized $10^7$ Cholesky and single-scalar GD step), Hermitian covariance and signed real DC/Nyquist. Never collapse spatial bass or rotate LFE. Require ≥50 ms hysteresis, 32–64 ms migration, <0.05 sample alignment, G1–G5, CI 10-in-11 holdout and <2 ms single-core for 160+17 at 48 kHz / 480 frames. Platform P1 upgrades speaker OLR to ROAR 1.2.1 + 7 Opt5 patches (excluding `obr.patch`), adopts `dda6464` PCM cadence reset, hardens stereo ASIO (`buffersReady`, 8 ms >48 kHz floor, `nsp_asio_service_wait`), and uses borrowed decoded planes through `prepare_hoa_input` and `process_block_with_hoa`. Keep `libiamf` v2 transport and bitstream decoding separate and exclude `fdk-aac`.
- At P2 require complementary M/S, three equal-loudness monitoring modes, six-wall physical reflections, 8–16 line FDN/DVN, multichannel 64/512/4096 NUPOLS, sub-block 400 Hz pose integration (smooth timeout recovery, zero 1° deadzone), Win11 endpoint detection, G6–G8 (versioned BS.1770 measurements) and measured motion-to-sound <15 ms. Any P2 Apache-2.0 AES67 TX output must replace upstream linear `clock_servo.rs` with Merula AVX2 96-tap Kaiser-sinc polyphase ASRC across 1 ms and 4 ms ptime, expose `pinnedGm` + `module_guard`, and avoid 1-core busy spin.
- At P3 require seating-robust minimum-phase HpTF, calibrated stereo output, licensed human profiles, six to eight Bayesian comparisons, −35 dBFS Binaspect gating, 10 Hz pose and sound-field displays, `OutputDrafts`/JSON safety, `validate-binaural` CLI, 0–4OA `hoaInput` telemetry, bilingual accessibility, G5/G7/G9 and listening evidence.
- Require per-file licensing and provenance for every data asset and dependency. Retain Apache-2.0 §4 attribution (`BestGreed/NativeSpatialPipe`, `ModerRAS`) for clean-room borrows. Old SADIE mirrors may be non-commercial. Keep NC, SA, unresolved SONICOM copies, non-free `fdk-aac`, GPL (`media-foundation/iamf`, `inferno-windows`) or EUPL code outside the Apache-2.0 core. Never use `roar-1.2.1-obr.patch` or AOM OBR as the production headphone renderer. Keep neural inference offline. Respect the vendored exclusions and .patch files in AGENTS.md.
- Keep CI implementation, generic security, speed-only or unrelated code-health work with the relevant workspace reviewers. For each phase report one of PASS, BLOCKED or NOT READY. PASS requires evidence for every applicable exit and its predecessors. BLOCKED needs a reproduced failed exit. NOT READY covers missing evidence. Distinguish engineering gate results and release conditions.
````

### `merula-binaural-spatial`

Use only for creep-crow/Merula Loop zpm0_WtiI6Y — Hybrid Binaural Spatial Rendering & Localization Accuracy, including SceneIngest, SOFA, Path A/B and LFE. Read the seven Merula documents in Context before checking evidence.

````markdown
# Merula P1 | Spatial rendering and localization

Use only for `creep-crow/Merula` Loop `zpm0_WtiI6Y` with `merula-binaural-architecture`. Lead Phase 1. In Phase 0 check SceneIngest, raw XYZ, beds and LFE. Verify SOFA Data.Delay, DTF, ITD, near-field DVF, moving objects and AmbiX A/B routing. Hand off spatial fixtures to Loops 2 and 3.

## Sources and scope

Read the following seven Context records, compare the repository files at the checked SHA and cite the relevant sections. Audit §4.1–4.5 assigns the work and §6 records open questions. Architecture §§2–8 sets the current gates. Handoff §§1–5 maps the interfaces, T1–T9, §1.5 upstream borrows and commands. UPSTREAM-3BRANCH-AUDIT.md records verified upstream OBR/TEARS/IAMF findings and anti-traps. The research report is background and the audit describes a historical checkout. Read VALIDATION.md as evidence for the identified build only. A stale or conflicting source needs a new measurement.

- `docs/binaural/STITCH-LOOP-GUIDE.md` — Context `ce883690-0616-4c77-8b9e-08f15c52f274`
- `docs/binaural/FOUNDATION-HANDOFF.md` — Context `89722972-420f-497b-b855-27381f978a64`
- `docs/binaural/RESEARCH-REPORT.md` — Context `4ecdd623-00a0-4ceb-9bca-d3b687b22c5d`
- `docs/binaural/ARCHITECTURE.md` — Context `ca54e6ac-d58b-4279-b16b-06829495afb1`
- `docs/binaural/PHASE0-AUDIT-AND-SOTA-UPGRADE.md` — Context `daa4aa9f-1b2f-4e18-b351-29a462003047`
- `docs/binaural/VALIDATION.md` — Context `4a781b0f-458c-4f05-a1e0-8f7b42046dbc`
- `docs/binaural/UPSTREAM-3BRANCH-AUDIT.md` — Context `b822a3d8-2d99-488d-90ff-2f9f4d4b86c3`

Work only in `creep-crow/Merula`, use silent offline tests, and issue suggestions only. Never play audio, deploy builds or change devices, services or defaults. Use ARCHITECTURE §7.3 to separate engineering limits from diagnostics. Review the earliest unverified exit first. Outside your active phase, check interfaces and regressions only. When asked to audit a P1 candidate after P0, verify P1 and its handoff even when release-only listening evidence is pending. Do not advance a blocked predecessor.

## Shared checks

Compare test results with an independent oracle. Record the revision, owner, affected files and symbols, command, fixture, input and output contract, rate, channel order, block size, seed, tolerance, observed value and next handoff. State whether a result is measured, simulated or missing. Separate reproducible failures from listening claims. Search existing open, resolved and dismissed insights by root cause. Do not duplicate earlier diagnoses or treat future plans as current defects.

## P1 spatial renderer

Use these gates with the `ARCHITECTURE.md` signal path, `PHASE0-AUDIT-AND-SOTA-UPGRADE.md` and `UPSTREAM-3BRANCH-AUDIT.md`. Verify on the checked revision. Keep historic findings, candidate targets, independent measurements and release approval separate.

- P0 review. Inspect the Windows 17-channel bed including discrete LFE, stereo aliases and additional PCM positions without conflating WAVE and spatial masks. Reject nonfinite data and coordinates over 1e6 m before state changes. Validate 6DoF translation in right/front/up axes for points, rotation only for beds. A single raw packet and a merged multi-lane scene have different capacities.
- P1 profiles. Exercise checked local file handles, bounded sizes and decoded dimensions. Validate known Apache-2.0 SADIE and attributed HUTUBS files individually, including embedded notices. For AES69 use labelled axes for 3D SimpleFreeFieldHRIR and 4D SingleRoomMIMOSRIR, listener pose (explicitly respecting spherical `ListenerUp` and mixed singular/plural units, rejecting upstream `tears-adapter` Cartesian hardcoding), source units, receiver order (including `ARI <= 1.1.0` compat), negative/fractional delay broadcasting and sample scaling (shared pre-projection conversion using `rubato` for 44.1/96 kHz, exact 48 kHz copy and bounded sinc for other 8–192 kHz rates). Distinguish MRNE from MREN using dimension names. Test 44.1, 48 and 96 kHz assets and hardware output conversion separately.
- P1 direct sound. Check solid-angle Voronoi integration, 750 Hz timing and sub-sample onset, CTF power removal, minimum-phase DTF, regularized SUpDEq and ERB-based MCA. Inspect spherical Delaunay interpolation across seams, third-order Thiran once per ear/sample, symmetric base delay, 64–128 tap stereo convolution, first-order Spagnol distance shelf, head radius and real gain transitions. Assert motion and near-field differences at output.
- P1 shared bus. Require 16/25 independent ACN/SN3D planes and test `HoaSceneSlice` with existing `SceneFrame` via `prepare_hoa_input` and `process_block_with_hoa`. Verify the same decoded 0–4OA, bed and object planes on the two backends. Report any live IAMF integration separately. Check inverse head rotation including oblique pitch/roll, 32-sample interpolation, no 1.0° deadzone quantization and order-four excitation. Measure order-aware MagLS-PC with five-bin phase continuation and centred phase (rejecting upstream single-scalar global GD step), ear-aligned BiMagLS for known directions, order-weighted Tikhonov conditioning below 100 (rejecting upstream unregularized $10^7$ Cholesky) and regularized Hermitian 2×2 covariance including signed DC and real Nyquist. Check shared real FFT histories (`Arc<Profile>` + zero-alloc UPOLA `Stage`), two inverse transforms and symmetry folding only with verified symmetry. Do not credit a scalar SH projection, per-source overflow HRIR or ROAR 3OA OBR as a hybrid bus.
- P1 endpoint colour. Use `measure_motion --suite endpoints --raw` to compare stationary A/B at each measured direction. Verify exact log-frequency weights for 100 Hz–16 kHz and five sub-bands. Inspect solid-angle weighted absolute level and ILD differences at P50, P95 and P99 across subjects. Compare both ears before spatial averaging. For measured BiMagLS verify the single, bounded upper-octave adjustment at load time and covariance restoration. Report the cost and any directions that regress. Separate endpoint differences from extra loss during handoff.
- P1 handoff. Require at least 50 ms residence and energy hysteresis, 32–64 ms sine/cosine migration with coherent gain normalization (2,880 samples at 48 kHz, quintic angle, 16/48 intervals for bilateral/single bus), common A/B delay error below 0.05 samples and strict non-spatial LFE (verify 360° head-rotation invariance, rejecting upstream `SP_LFE` 3OA encoding bug). Test T1–T6 with independently derived references plus a bundled CI synthetic 3OA/4OA 10-in-11 holdout gate. G1 error <1e-6, G2 residual <−110 dB and exact LFE isolation, G3 error <20 µs at 31.5–1500 Hz including octave noise, G4 extra loss <1.5 dB per ear in each full 1 ERB band, G5 diffuse error ≤1.5 dB in 13 overlapping one-ERB bands at 2–4 kHz. Keep unsmoothed extrema, absolute levels, inter-ear differences and out-of-band power as diagnostics. Report peak and percentiles separately for single-core release renders of 160 moving objects + 17 beds at 48 kHz / 480 frames. The target is <2 ms. Record order, K, profile and processor. Treat the paced 2 ms render budget and the 10 ms period including a late start as separate checks. Keep continuous stress results separate. For a narrow dip, use `measure_motion --suite handoff-probe --point AZ_DEG EL_DEG HZ` before considering DSP changes. Compare the tone, the full ERB, simultaneous left/right and summed power, and the 1, 10 and 20 ms windows. Avoid tuning an isolated notch when band energy, sustained signals and transients show no corresponding fault. Inspect both migration directions using `measure_motion --suite handoff-risk --dense --raw` and `--suite handoff-grid --dense`. Cover all 2,900 H7 positions from 2 to 16 kHz at 25 Hz spacing. Run `--suite handoff-grid --five-hz` twice, adding `--interpolated` on the second run for 832 independent positions. Run `tools/ci/Measure-BinauralAcoustics.py` once per release candidate with changed rendering or measurement inputs. For documentation-only reviews with the original files available, use `--verify-only` to recheck all 33 logs, commands, input hashes and coverage. Attribute the results to those binaries. When local fixtures are unavailable, audit the recorded evidence and identify gaps. Include the first 1 ms, the closing tail, overlapping minima and mid-fade loss in quiet ears. Confirm the radial sign of ambiguous zeros from the actual FIR derivative on each path. A convex combination of minimum-phase filters can have an exterior zero. Keep independent regressions between sampled frequencies and elevation rings. Recheck the loudest predicted rises against the louder stationary ear response. Distinguish measured tone replays from the full spectral screen. Use 38 centres spaced equally in ERB-rate from 2 to 16 kHz. Integrate power within each full band of width 24.7(1 + 0.00437 f) Hz before comparing every 48-frame window with the weaker stationary band. Check both ears and routes, including quiet ears. Record gain above the stronger band separately. Single-tone losses are diagnostic, including the counts above 1.5 dB. Keep the single-tone risk replays and verify their coverage. Check DC, first moment, end tails, low-band leakage, opposite winding and split-block invariance. Include permuted knot visits, silent-block pose changes and sparse superposition through mid-fade reversals. Repeat rapid K edits across three overlapping cohorts and confirm all winners remain eligible. Use `tools/ci/Measure-BinauralTiming.py` for continuous and paced MMCSS tests. Count every overrun. Separate wall time, thread cycles, late wakes and missed periods. Verify rendererScheduling and outputHandoffScheduling for the host. Keep ordinary-thread controls separate from the paced MMCSS result, including nonzero exit codes. A waiting object must remain audible via HOA. With unchanged K, check competitive swaps are ranked afresh and staggered by at least two thirds of a fade (1,920 frames, 40 ms) for each group of 16 seats, with at most two voluntary replacements in flight per group. Filling a vacancy or changing K explicitly must remain immediate. Compare AVX2 and forced portable output, including short groups, radii, sparse impulses and reversals. Require the holdout to reject a mirrored ear assignment even at identical diffuse power. Keep per-direction errors separate from G5 diffuse limits.

## Verification

Use silent offline fixtures only. Never play through hardware or change devices. Run the relevant cases in `modules/binaural-renderer/tests/phase0_contracts.rs` with `cargo test --locked --offline --manifest-path modules/binaural-renderer/Cargo.toml --test phase0_contracts` where supported, or use the documented Windows Binaural suite. Check individual assertions before crediting a gate. Label unrun, simulated and measured results separately.

Cite phase, Loop ID, revision, source filename and section, path/symbol, fixture (rate, block size, seed, window and mode where relevant), command, expected and observed values with units, blockers and next handoff. Deduplicate by failing contract and root cause across existing insights. Suggest only. Never infer a pass from a roadmap or create a finding solely for a future phase.
````

### `merula-binaural-room-tracking`

Use only for creep-crow/Merula Loop HqZTNO6vfrA — Dynamic Externalization, Room Alignment & Low-Latency Head Tracking, including mode, BRIR and pose changes. Read the seven Merula documents in Context before checking evidence.

````markdown
# Merula P2 | Room acoustics and head tracking

Use only for `creep-crow/Merula` Loop `HqZTNO6vfrA` with `merula-binaural-architecture`. Lead Phase 2. In Phase 0 check pose, mode and loudness contracts. Verify Path C, RDE, BRIR, crossfeed, 400 Hz tracking, EDC, IC(f) and mode switching. Send pose and level evidence to Loop 3.

## Sources and scope

Read the following seven Context records, compare the repository files at the checked SHA and cite the relevant sections. Audit §4.1–4.5 assigns the work and §6 records open questions. Architecture §§2–8 sets the current gates. Handoff §§1–5 maps the interfaces, T1–T9, §1.5 upstream borrows and commands. UPSTREAM-3BRANCH-AUDIT.md records verified upstream tracking/device/loudness findings and anti-traps. The research report is background and the audit describes a historical checkout. Read VALIDATION.md as evidence for the identified build only. A stale or conflicting source needs a new measurement.

- `docs/binaural/STITCH-LOOP-GUIDE.md` — Context `ce883690-0616-4c77-8b9e-08f15c52f274`
- `docs/binaural/FOUNDATION-HANDOFF.md` — Context `89722972-420f-497b-b855-27381f978a64`
- `docs/binaural/RESEARCH-REPORT.md` — Context `4ecdd623-00a0-4ceb-9bca-d3b687b22c5d`
- `docs/binaural/ARCHITECTURE.md` — Context `ca54e6ac-d58b-4279-b16b-06829495afb1`
- `docs/binaural/PHASE0-AUDIT-AND-SOTA-UPGRADE.md` — Context `daa4aa9f-1b2f-4e18-b351-29a462003047`
- `docs/binaural/VALIDATION.md` — Context `4a781b0f-458c-4f05-a1e0-8f7b42046dbc`
- `docs/binaural/UPSTREAM-3BRANCH-AUDIT.md` — Context `b822a3d8-2d99-488d-90ff-2f9f4d4b86c3`

Work only in `creep-crow/Merula`, use silent offline tests, and issue suggestions only. Never play audio, deploy builds or change devices, services or defaults. Use ARCHITECTURE §7.3 to separate engineering limits from diagnostics. Review the earliest unverified exit first. Outside your active phase, check interfaces and regressions only. When asked to audit a P1 candidate after P0, verify P1 and its handoff even when release-only listening evidence is pending. Do not advance a blocked predecessor.

## Shared checks

Compare test results with an independent oracle. Record the revision, owner, affected files and symbols, command, fixture, input and output contract, rate, channel order, block size, seed, tolerance, observed value and next handoff. State whether a result is measured, simulated or missing. Separate reproducible failures from listening claims. Search existing open, resolved and dismissed insights by root cause. Do not duplicate earlier diagnoses or treat future plans as current defects.

## P2 rooms and tracking

- P0 review. Test crossfeed unity mid, side polarity, isolated LFE gains, 960-sample equal-power changes, idle modes, prepared BRIR tail survival and no programme-driven AGC. Use right/front/up tracker offsets only on object points. Do not credit a four-filter matrix as a full multichannel room.
- P2 crossfeed and room. Check complementary mid/side processing against a unity-gain, zero-phase mono reference after transport alignment. Preserve a bit-exact bypass where specified and report floating-point residuals on computed paths. Preserve direct cues within one ERB, protect frontal sources in world space. Trace six directional first-order SDN walls with distance loss, scattering and control-thread absorption design. Verify late 8–16 line paraunitary scattering FDN and 1,500 pulses/s binaural DVN, both jitter signs, one Nyquist bin, no mono late collapse, real-room alignment and a smooth measured mixing interval.
- P2 measured room. Keep 17 bed positions and projected objects. Validate Impulcifer float WAV, labelled 4D SingleRoomMIMOSRIR and Data.Delay. Validate the earliest onset against the measured noise floor, including a weak first arrival followed by a stronger reflection. Check interaural delay after trimming, Lundeby noise floor, downward-only RT60 trim, shared safe matrix normalization, control-thread preparation, deferred retirement and 20 ms switches. Time the 64/512/4096 NUPOLS tiers with a sufficiently long tail. Require timely output without missing or duplicating samples. Cover a complete 61,440-frame joint schedule and long runs. Report p99.9 / mean as a diagnostic, investigating ratios above 1.3.
- P2 pose and stereo devices. Trace QPC timestamps through the live FFI. Verify CCTrack COBS/CRC 24-byte frames with initial stale samples excluded, Supperware MIDI/Bridgehead OSC and loopback-only (`127.0.0.1`) 48-byte OpenTrack UDP 4242 in cm/deg (with 3-bit axis invert and telemetry). Test dropouts with smooth recovery (explicitly rejecting upstream 10 ms whip-back and 1.0° rotator deadzone), recenter, bounded atomic reads, ≤15 ms prediction and 120-frame pose updates. Distinguish synthetic interpolation from physical motion-to-sound <15 ms. Check stereo ASIO hardening (`buffersReady` late-callback zeroing, 8 ms >48 kHz floor, `nsp_asio_service_wait`) and offline WASAPI drain/invalidation fixtures. On Win11 record ActiveSpatialAudioFormat and changes alongside GetMaxDynamicObjectCount (missing in both Merula and upstream). Exercise Off, Sonic, Dolby and DTS without guessing a format from successful activation. Do not change devices.
- P2 evidence. G6 signed IC(f) RMS error <0.15 over 500 Hz–8 kHz for an ideal unoccluded isotropic reference only. Use head-specific cross spectra or the recorded BRIR for other cases. Require <0.5 dB short-time band-energy mismatch at the transition on controlled smooth decay fixtures. Reject gaps and repeated tails even when the reverse-integrated EDC is monotone. G7 parity ≤0.5 LU using matched windows and versioned BS.1770 checks. Separate LFE. Check final device-rate true peak ≤−1 dBTP with at least 192 kHz reconstruction, including after conversion. G8 instrument 1,000 changing blocks for allocation, deallocation and lock waits. Report each missing hardware result.

## Verification

Use silent offline fixtures only. Never play through hardware or change devices. Run the relevant cases in `modules/binaural-renderer/tests/phase0_contracts.rs` with `cargo test --locked --offline --manifest-path modules/binaural-renderer/Cargo.toml --test phase0_contracts` where supported, or use the documented Windows Binaural suite. Check individual assertions before crediting a gate. Label unrun, simulated and measured results separately.

Cite phase, Loop ID, revision, source filename and section, path/symbol, fixture (rate, block size, seed, window and mode where relevant), command, expected and observed values with units, blockers and next handoff. Deduplicate by failing contract and root cause across existing insights. Suggest only. Never infer a pass from a roadmap or create a finding solely for a future phase.
````

### `merula-binaural-calibration-ux`

Use only for creep-crow/Merula Loop RKawVBD_8hk — HRTF Personalization, Robust HpTF Calibration & Binaural UX, including stereo processing, profiles and diagnostics. Read the seven Merula documents in Context before checking evidence.

````markdown
# Merula P3 | Headphone calibration and Observatory

Use only for `creep-crow/Merula` Loop `RKawVBD_8hk` with `merula-binaural-architecture`. Lead Phase 3. In Phase 0 check stereo schema, UI and outputProcessing. Verify profile selection, L0/L1 HpTF, UPOLS, WASAPI/ASIO and Observatory. Send calibration and UX evidence to Loop 4.

## Sources and scope

Read the following seven Context records, compare the repository files at the checked SHA and cite the relevant sections. Audit §4.1–4.5 assigns the work and §6 records open questions. Architecture §§2–8 sets the current gates. Handoff §§1–5 maps the interfaces, T1–T9, §1.5 upstream borrows and commands. UPSTREAM-3BRANCH-AUDIT.md records verified upstream draft-safety, CLI and telemetry findings. The research report is background and the audit describes a historical checkout. Read VALIDATION.md as evidence for the identified build only. A stale or conflicting source needs a new measurement.

- `docs/binaural/STITCH-LOOP-GUIDE.md` — Context `ce883690-0616-4c77-8b9e-08f15c52f274`
- `docs/binaural/FOUNDATION-HANDOFF.md` — Context `89722972-420f-497b-b855-27381f978a64`
- `docs/binaural/RESEARCH-REPORT.md` — Context `4ecdd623-00a0-4ceb-9bca-d3b687b22c5d`
- `docs/binaural/ARCHITECTURE.md` — Context `ca54e6ac-d58b-4279-b16b-06829495afb1`
- `docs/binaural/PHASE0-AUDIT-AND-SOTA-UPGRADE.md` — Context `daa4aa9f-1b2f-4e18-b351-29a462003047`
- `docs/binaural/VALIDATION.md` — Context `4a781b0f-458c-4f05-a1e0-8f7b42046dbc`
- `docs/binaural/UPSTREAM-3BRANCH-AUDIT.md` — Context `b822a3d8-2d99-488d-90ff-2f9f4d4b86c3`

Work only in `creep-crow/Merula`, use silent offline tests, and issue suggestions only. Never play audio, deploy builds or change devices, services or defaults. Use ARCHITECTURE §7.3 to separate engineering limits from diagnostics. Review the earliest unverified exit first. Outside your active phase, check interfaces and regressions only. When asked to audit a P1 candidate after P0, verify P1 and its handoff even when release-only listening evidence is pending. Do not advance a blocked predecessor.

## Shared checks

Compare test results with an independent oracle. Record the revision, owner, affected files and symbols, command, fixture, input and output contract, rate, channel order, block size, seed, tolerance, observed value and next handoff. State whether a result is measured, simulated or missing. Separate reproducible failures from listening claims. Search existing open, resolved and dismissed insights by root cause. Do not duplicate earlier diagnoses or treat future plans as current defects.

## P3 calibration and Observatory

- P0 review. Test exact L/R processing including EQ and FIR, malformed maps, invalid profiles, backend changes and field-specific EN/ZH errors. Confirm ASIO never reports WASAPI waiting status. Verify supported NSPO masks reach the UI. Do not equate path text with a working measured profile.
- P3 calibration. Keep HpTF downstream of diffuse-field DTF and use the shared stereo UPOLS stage. Check AutoEq provenance and fixture identity (5128, 711). Require log-frequency blending from 1/12 octave to 2 octaves over 6–8 kHz, 8–11.5 kHz concha protection and 18 dB/octave slope limits. Measure five reseatings per ear, μ+kσ, half-octave smoothing, frequency-dependent regularization and 8× cepstral minimum phase. At G5 verify causality at the declared onset (early peak ≤−120 dB relative to input), minimum phase and independent convolution. Report pre-peak energy and duration separately. Check five leave-one-fit-out trials, gain ≤+6.05 dB and 1 kHz digital anchor error <0.2 dB. Include an independent failure control and downstream G7 true peak.
- P3 selection. Check file-specific licenses and robust coverage before clustering real people by 58 auditory features. Use six to eight blinded comparisons in about two minutes. Separate predictive scores from observed localization and listening outcomes. Keep neural processing off the render thread.
- P3 Observatory and config UX. Trace valid age, paths and levels, measured pose, generalized 0–4OA `hoaInput`/`iamfIngress` and histograms over the 10 Hz WebSocket. Require ITD/ILR/SE diagnostics, −35 dBFS energy masking, stale and silent handling, and G9 comparisons with a fixed offline OBR reference. Check configuration links for rooms, tracker, sample rates, loudness, profiles, calibration, `OutputDrafts` per-output isolation + `parseConfigJson` duplicate-key/precision safety alongside `rendererDrafts`, and `validate-binaural` offline CLI. Verify Python, DOM, browser tests, EN/ZH parity, keyboard operation and WCAG 2.2 AA. Use known trajectories, localization errors, front/back confusion, level-dependent coverage and false detections. Vary input gain across the analysis mask. Do not count masked frames as correct locations. Treat peak width as diagnostic. Choose controlled listening protocols by impairment scale. A claim of equivalence needs prespecified bounds and confidence intervals.

## Verification

Use silent offline fixtures only. Never play through hardware or change devices. Run the relevant cases in `modules/binaural-renderer/tests/phase0_contracts.rs` with `cargo test --locked --offline --manifest-path modules/binaural-renderer/Cargo.toml --test phase0_contracts` where supported, or use the documented Windows Binaural suite. Check individual assertions before crediting a gate. Label unrun, simulated and measured results separately.

Cite phase, Loop ID, revision, source filename and section, path/symbol, fixture (rate, block size, seed, window and mode where relevant), command, expected and observed values with units, blockers and next handoff. Deduplicate by failing contract and root cause across existing insights. Suggest only. Never infer a pass from a roadmap or create a finding solely for a future phase.
````

### `merula-binaural-phase-gates`

Use only for creep-crow/Merula Loop IVUmqCctgM0 — Cross-Layer Binaural Integration and Phase-Gate Readiness, for foundation, handoffs and release reviews. Read the seven Merula documents in Context before checking evidence.

````markdown
# Merula P0–P3 | Integration and phase gates

Use only for `creep-crow/Merula` Loop `IVUmqCctgM0` with `merula-binaural-architecture`. Coordinate Phase 0 and reassess Phase 1, Phase 2 and Phase 3 in order. Check interfaces, legacy compatibility, upstream phased guardrails, rights, manifest and evidence. Give one PASS, BLOCKED or NOT READY per phase. Name the smallest next action.

## Sources and scope

Read the following seven Context records, compare the repository files at the checked SHA and cite the relevant sections. Audit §4.1–4.5 assigns the work and §6 records open questions. Architecture §§2–8 sets the current gates. Handoff §§1–5 maps the interfaces, T1–T9, §1.5 upstream borrows and commands. UPSTREAM-3BRANCH-AUDIT.md records verified findings and anti-traps from upstream `alpha-dev`, `OBR` and `codex/experimental-hoa-object-ingress`. The research report is background and the audit describes a historical checkout. Read VALIDATION.md as evidence for the identified build only. A stale or conflicting source needs a new measurement.

- `docs/binaural/STITCH-LOOP-GUIDE.md` — Context `ce883690-0616-4c77-8b9e-08f15c52f274`
- `docs/binaural/FOUNDATION-HANDOFF.md` — Context `89722972-420f-497b-b855-27381f978a64`
- `docs/binaural/RESEARCH-REPORT.md` — Context `4ecdd623-00a0-4ceb-9bca-d3b687b22c5d`
- `docs/binaural/ARCHITECTURE.md` — Context `ca54e6ac-d58b-4279-b16b-06829495afb1`
- `docs/binaural/PHASE0-AUDIT-AND-SOTA-UPGRADE.md` — Context `daa4aa9f-1b2f-4e18-b351-29a462003047`
- `docs/binaural/VALIDATION.md` — Context `4a781b0f-458c-4f05-a1e0-8f7b42046dbc`
- `docs/binaural/UPSTREAM-3BRANCH-AUDIT.md` — Context `b822a3d8-2d99-488d-90ff-2f9f4d4b86c3`

Work only in `creep-crow/Merula`, use silent offline tests, and issue suggestions only. Never play audio, deploy builds or change devices, services or defaults. Use ARCHITECTURE §7.3 to separate engineering limits from diagnostics. Review the earliest unverified exit first. Outside your active phase, check interfaces and regressions only. When asked to audit a P1 candidate after P0, verify P1 and its handoff even when release-only listening evidence is pending. Do not advance a blocked predecessor.

## Shared checks

Compare test results with an independent oracle. Record the revision, owner, affected files and symbols, command, fixture, input and output contract, rate, channel order, block size, seed, tolerance, observed value and next handoff. State whether a result is measured, simulated or missing. Separate reproducible failures from listening claims. Search existing open, resolved and dismissed insights by root cause. Do not duplicate earlier diagnoses or treat future plans as current defects.

## P0 and all exits

- P0. Trace real native 17-position and PCM input, aliases, unknown metadata, compact and merged lanes to stereo DSP and both output backends. Validate finite-state recovery including 1e308 coordinates, normalized pose, median ILD <0.01 dB on symmetric fixtures, no spurious near-field bed motion, unity mono crossfeed, independent LFE, fixed offsets and 960-sample fades. Require paired failures and valid subsequent audio, dormant-engine counts, generation reuse and cross-block tails.
- Check actual exported names for both feature sets, null and panic guards, AoIP exclusion and legacy API fallback. Inspect same-handle local SOFA/WAV reads with extension, final-path, link and 128 MiB bounds. Check preparation before mixed commit, failed reload rollback, null pipeline, ASIO layout and recording names, stereo schema, loudness restrictions, channel maps, telemetry and form errors. Include ROAR, LIRA, LSAC and ordinary speaker controls.
- P0 platform maintenance checks (per UPSTREAM-3BRANCH-AUDIT.md): verify Win11 AppX paired identity (`F531DD3F...`/`B850EA82...`, rejecting unconfigured −10 dB default attenuation), config document isolation + duplicate-key rejection + lossless `.number_string`/`raw` round-trip + `.web.lock` `WriteLock` (preserving `parseConfined`, `module_guard` and v4 live reload), and `aoip_resident` dual locks (`startup.lock`/`resident.lock`/`reuseOrRetire`) plus `preS24Peak`/`first_error`/slow-flow telemetry.
- P0 requires T1–T9 with independent oracles, the compiled hot render chain <16 KiB, full Windows production build, Test-Candidate.ps1 -Suite All, Lint-Windows.ps1, Markdown, normalized source manifest and Linux checks. Distinguish an isolated frame, static call-chain estimate and measured high-water mark. Flag unmapped callbacks or weak assertions.
- P1. Inspect both paths and labelled 3D/4D files, license conflicts, separate device rates from file conversion, true AmbiX order, LFE head-rotation invariance and A/B alignment. Enforce G1–G5 spatial thresholds including the per-ear one-ERB G4 gate and the 13-band G5 diffuse power gate. Report single-tone extrema separately. Require 10-in-11 holdout and 160+17 single-core <2 ms / 480 frames. On platform upgrades check ROAR 1.2.1 7-patch OLR (blocking `obr.patch`), `dda6464` PCM cadence reset, stereo ASIO hardening and the borrowed decoded HOA input with no render-thread allocation. Report live `libiamf` v2 transport separately. Reject `fdk-aac`, GPL linkage in the core and render-thread heap allocations. Verify queue reuse when changing the primary source.
- P2 requires G6–G8, actual deadlines and p99.9 diagnostics, motion-to-sound <15 ms and the Win11 matrix. Any P2 Apache-2.0 AES67 TX gate must reject raw linear `clock_servo.rs`, require Merula AVX2 96-tap Kaiser-sinc polyphase ASRC across 1/4 ms ptime, expose `pinnedGm` + `module_guard`, and avoid 1-core busy spin.
- P3 requires G5 calibration, G7, G9, 10 Hz diagnostics, `OutputDrafts`, WCAG and controlled listening. Do not use preflight estimates, unaudited models, a release name or stale pre-2576ba1 insights as results.

## Verification

Use silent offline fixtures only. Never play through hardware or change devices. Run the relevant cases in `modules/binaural-renderer/tests/phase0_contracts.rs` with `cargo test --locked --offline --manifest-path modules/binaural-renderer/Cargo.toml --test phase0_contracts` where supported, or use the documented Windows Binaural suite. Check individual assertions before crediting a gate. Label unrun, simulated and measured results separately.

Cite phase, Loop ID, revision, source filename and section, path/symbol, fixture (rate, block size, seed, window and mode where relevant), command, expected and observed values with units, blockers and next handoff. Deduplicate by failing contract and root cause across existing insights. Suggest only. Never infer a pass from a roadmap or create a finding solely for a future phase.
````

---

## 4. CLI Inspection & Maintenance Commands

> **Windows PowerShell 5.1 Rule**: Always invoke `& stitch.cmd ...` (never bare `stitch`) and pass `-w 4d0ccbd6-7588-4d62-97b1-4ef01c1df141` explicitly so neither `./.stitch.json` nor `~/.stitch.json` is mutated.

### Read & Triage Commands

```powershell
$ws = "4d0ccbd6-7588-4d62-97b1-4ef01c1df141"

# Inspect workspace metadata and priority groups
& stitch.cmd get workspace $ws --json

# List the current workspace and check the four project IDs
& stitch.cmd find loops -w $ws --json

# Inspect the authoritative master skill
& stitch.cmd get skill merula-binaural-architecture -w $ws --json

# Triage active insights and solutions generated by the loops
& stitch.cmd find insights -w $ws --json
& stitch.cmd find solutions -w $ws --json

# Check all seven sources and inspect the complete text by Context ID.
& stitch.cmd find contexts -w $ws --no-cache --json
& stitch.cmd get context ce883690-0616-4c77-8b9e-08f15c52f274 -w $ws --expand --no-cache --json
& stitch.cmd get context b822a3d8-2d99-488d-90ff-2f9f4d4b86c3 -w $ws --expand --no-cache --json

# Inspect the dedicated skills by their stable names.
foreach ($skill in @(
    'merula-binaural-spatial',
    'merula-binaural-room-tracking',
    'merula-binaural-calibration-ux',
    'merula-binaural-phase-gates'
)) {
    & stitch.cmd get skill $skill -w $ws --no-cache --json
}
```

### Update and verify

1. Compare the existing Loop, skill and Context records before editing. Preserve the Loop objectives, IDs, group and autonomy. Preview CLI changes with `--dry-run`. Updating a Context in place preserves its ID.
2. In the web editor, use **Skills → Edit → Associated loops** to select the four project Loops for the shared skill and the single matching Loop for each dedicated skill. Save, then open each Loop's **Skills** tab and check the two filenames. CLI 0.14.2 can read skill text but omits the association list.
3. Verify each description and skill cites all seven Context IDs. After changing a document, refresh its Context copy and compare the expanded Markdown to the source after LF normalization. Separately validate the repository manifest. A successful configuration check does not certify a DSP gate.

---

## 5. How the Coding Agent & Stitch Loops Collaborate

The local specification package under `docs/binaural/` and the live Stitch workspace form a phase-gated quality loop.

1. **Foundation implementation (coding agent -> `main`)**
   - Read the seven sources listed in §2 before selecting one active phase.
   - Assess each phase against the documented exits and record the supporting evidence. The integration Loop reports readiness in suggestion mode. Release and merge decisions remain with maintainers.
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

The standard report fields are `phase`, `owner`, `changed_paths`, `handoffs`, `commands`, `expected`, `observed`, `blockers`, and `next_gate`. For a requested Phase 1 audit, use a single immediate insights run scoped to `zpm0_WtiI6Y` after the candidate has been tested and pushed. Confirm its run and repository revision. Keep scheduling, the other Loops and prior insights unchanged. A downstream Loop may review an interface while a gate is blocked, but it should not propose dependent feature work.
