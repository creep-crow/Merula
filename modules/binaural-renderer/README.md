# Merula Binaural Renderer

English · [简体中文](README.zh-CN.md)

Select binaural rendering and stereo WASAPI or ASIO output in your playback configuration. Spatial input, device output, and calibration are three separate stages. The 7.1.4 input preset does not restrict Windows extended bed channels, while the output side accepts only L and R calibration channels. LSAC remains a separate laptop-speaker path. Avoid enabling a second spatializer on the headphone endpoint.

## Data and timing

- `SceneFrame` accepts planar PCM. The internal timebase is 48 kHz with a fixed engine block size of 1–4,096 frames (Croksor typically uses 480 frames). Each object's `slot_id` and `generation` jointly identify a continuous source. Pre-weighted data uses unity gain.
- Raw object positions follow Windows right, up, back coordinates. `HeadPose` uses right, forward, up with a unit quaternion and metric translation. Bed positions rotate only. Positive azimuth points left. ITD is right-ear delay minus left-ear delay, so positive values mean the left ear leads.
- The discrete `.1` channel may be supplied once via `SceneFrame.lfe` or `BedChannel::LowFrequency`. It bypasses spatialization, room simulation, crossfeed, and loudness matching. After rendering, it is summed equally into left and right before user output processing.
- Non-LFE signals across all three modes share a 48-frame head-center time reference. Longer pre-delays embedded in measured room files are preserved. On the first switch to a long-delay matrix, the previous path keeps playing during warmup and then transitions with a 960-frame sine/cosine crossfade. In-phase program material can sum roughly 3 dB higher at the midpoint than a single path. Output limiter lookahead is timed separately. The 20 ms mode-switch crossfade and 60 ms object handoff between paths are measured separately.
- Binaural configuration accepts only regular local files, with a 128 MiB per-file read limit for SOFA and BRIR assets. When switching paths, the host prepares files, FFT plans, room energy, and delays in the background; if preparation fails, the previous configuration stays active. `update` applies scalar parameters. Invalid scenes do not advance filter or crossfade state.

## Ear profiles and soundfield

Hybrid mode defaults to [University of York SADIE II v2-2 H7](data/NOTICE-SADIE.md). The source file contains 2,818 measured directions with 256 samples per ear. The control thread computes spherical area weights, diffuse-field equalization, and interaural time differences to build 128-tap minimum-phase directional filters. H7 is a general-purpose starting point. The in-app head-radius control adjusts propagation ITD but cannot reconstruct an individual listener's pinna.

| Setting | Behavior and limits |
|---|---|
| `binaural.decoder` | Defaults to `bimagls`, applying separate propagation alignment to left and right ears. The alternative `magls-pc` uses a single soundfield bus with mid/side low-frequency compensation. Switching decoders requires a session restart. Dynamic handoff results for both decoders are recorded in the [validation record](../../docs/binaural/VALIDATION.md). |
| Direct objects and order | Defaults to 16, configurable from 0–64. Foreground objects are convolved individually. Remaining objects and directional bed channels use a 3rd-order (16-channel) or 4th-order (25-channel) Ambisonic bus. Automatic ranking considers energy, distance, transients, frontal weight, and dwell time. Normal handoff and minimum dwell are each 60 ms. When multiple objects compete, the highest-scoring swap runs first, exchanging at most one pair per 16 slots every 40 ms with at most two simultaneous handoff pairs per group. Waiting objects continue playing from the soundfield bus. Exiting objects preserve their old signal tail. |
| Head radius and near field | Defaults to 87.5 mm (range 70–110 mm). `binaural.nearFieldDvf` is enabled by default and applies to direct objects within 1 m. Order, radius, direct limit, and near-field compensation adjust live. |
| Custom profile | Loads local `SimpleFreeFieldHRIR` files at 8–192 kHz. The file must identify left/right ears, axis names, coordinates, and delay units. Import failures report errors. Analytic reference heads are for offline comparison only. |
| Device sample rate | Fixed at 48 kHz internally. ASIO and WASAPI exclusive support six rates — 44.1, 48, 88.2, 96, 176.4, or 192 kHz — and negotiate the selected rate. In WASAPI shared mode, Automatic (saved as 48000) follows the Windows mix rate, while specifying any explicit non-automatic rate requires an exact match with the system mixer. Check the measured rate after starting a session. |

When external head tracking is enabled, Croksor reads pose at 4 × 120 frames within each 480-frame input packet. Each read captures the actual QPC timestamp and applies bounded prediction using estimated output latency and intra-block offset. Protocols without sensor timestamps use the local receive timestamp. Consuming poses at 400 Hz does not by itself establish physical motion-to-sound latency. When changing the direct-object limit significantly while tracking is active, at most two existing object slots migrate every 10 ms. The target value is stored in configuration, and Observatory displays the active direct count. Sessions without tracking keep the standard update behavior.

When receiving a decoded soundfield, the host first calls `prepare_hoa_input` on the control thread. In steady `hybrid` mode, pass the `HoaSceneSlice` array alongside the existing `SceneFrame` to `process_block_with_hoa`. Each soundfield uses `(order + 1)²` ACN/SN3D planes from order 0 up to the active decode order. The bilateral decoder prepares an additional single bus for native soundfields. Plain `process_block` calls continue draining delivered tails. This interface accepts PCM; IAMF bitstreams and host-DLL element transport are not yet wired.

## Modes and verification

| Mode | Scope |
|---|---|
| `crossfeed` | Preserves the L+R sum signal and adjusts low-frequency crossfeed via the difference channel. |
| `hybrid` | Adds six-wall early reflections, an 8-line 4-stage scattering FDN, and binaural DVN on top of Path A/B localization. World-space front protection stays independent of head rotation. Setting `externalization` to 0 returns to dry sound. |
| `brir` | Multichannel rooms ingest directional beds and reprojected objects directly, summing the discrete LFE channel at the end. Legacy four-channel matrices continue using stereo input. |

### Room input types

- **Multichannel measured.** [PreparedBrir](src/brir_profile.rs) accepts 4D `SingleRoomMIMOSRIR` SOFA, 16-channel Impulcifer, and 14-channel HeSuVi 32-bit float or signed PCM WAV files. Supported import rates are 8–192 kHz, resampled internally to 48 kHz. Both raw file size and decoded size limits are checked separately. Columns are aligned to the earliest reliable first arrival, and cold-start warmup uses the maximum first arrival across valid input columns. Optional `decayTrimS` shortens tails only when the Lundeby fit is reliable.
- **Real-time mapping.** [BrirRoom](src/brir.rs) preserves individual input columns for standard rooms. Dense measurements cover bed directions first and then select up to 32 columns by azimuth and orientation, interpolating remaining directions. Response length is capped at 480,000 frames per ear. [NUPOLS](src/nupols.rs) handles the first 64 frames via direct FIR and partitions the remainder into 64-, 512-, and 4096-frame stages. Safety limits for the standard output EQ convolver remain unchanged.
- **Stereo matrix.** 48 kHz four-channel WAV in LL, LR, RL, RR order, where the first letter is the input channel. Up to 65,536 frames per channel. Leave `decayTrimS` blank. Mode switches preserve unchanged active paths; swapping in a new room warms up first and then applies a 20 ms equal-power crossfade. Old resources are reclaimed on the control thread.

### Calibrating the synthetic room with measured data

Rust callers can calibrate room divergence on the control thread using [RoomAlignment](src/room/alignment.rs). Specify room dimensions, listener position, and source position via `RoomReference`, with optional high/low-frequency absorption coefficients for the six walls. When `fit_mixing_time` is enabled, the measured mixing time is adopted only if measurements are consistent, respect the propagation lower bound, and improve the early-reflection envelope; otherwise the geometric model is retained.

Call `RoomAlignment::from_room` or `from_brir` and inspect `report()` for fitted column count, RT60, four-window early-reflection residuals, mixing-time selection, and correction clamping. Use `configure(&mut cfg.hybrid)` to apply matching dimensions and decay, then call `engine.set_room_alignment(Some(&fit))` between blocks. Passing `None` clears the alignment so dimensions and RT60 can be edited freely. Desktop builds use the default wall model; selecting a measured room file does not automatically alter Hybrid mode.

From the repository root, prepare the toolchain per [AGENTS.md](../../AGENTS.md) and run the silent tests:

```powershell
./tools/ci/Test-Candidate.ps1 -Python (python -c "import sys; print(sys.executable)") -Suite Binaural
./tools/ci/Test-Phase2.ps1 -Stage P2.1,P2.2,P2.3
```

Cross-layer integration also requires building the product and running `-Suite All`. See [head tracking setup and recentering](../../docs/user-guide.md#head-tracking-and-windows-spatial-sound), the [phased implementation plan](../../docs/binaural/FOUNDATION-HANDOFF.md#6-phase-2-分段实施计划), [C ABI notes](../croksor/README.md#binaural-controls), and the [validation record](../../docs/binaural/VALIDATION.md). Offline checks do not replace hardware latency measurements or controlled blind listening tests.
