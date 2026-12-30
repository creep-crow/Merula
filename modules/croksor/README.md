# Croksor
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

Croksor, which means Crossover, is responsible for NSp’s real-time audio processing and output handover. The Rust crate is named `nsp-croksor`, and the Windows product is `nsp_croksor.dll`.

| Source code location | Responsibilities |
| --- | --- |
| `src/input/` | Capture data interpretation, unified input alignment, deadlines and render wake-up |
| `src/render/` | Rendering backend dispatch, binaural headphone rendering, ROAR OLR input adaptation, LIRA DLL adaptation and layout definition |
| `src/dsp/` | Common output processing, limiting, optional upmixing and LSAC adaptation |
| `src/output/` | Pool block leasing and returning, output routing and AoIP handover |
| `src/observability/` | Telemetry tap and recording bypass |
| `src/packet.rs` | Real-time processing of assemblies, workers and existing C ABIs |

After [preparing dependencies](../../docs/build.md), run
`./modules/croksor/Build.ps1 -Features aoip-output -Test` from the repository
root to build and test the product feature set. Inferno uses the source in
`modules/inferno-windows`. Set `bridgeDll` to the resulting `nsp_croksor.dll`.

## ROAR speaker rendering

Croksor uses ROAR 1.2.1 for object-based loudspeaker rendering (OLR). The
host prepares the speaker geometry once per renderer. In the compact path
it also registers individual mono elements and the 7.1.4 bed before rendering.
Sparse blocks leave omitted elements in place. Reusing a slot for a new
source generation resets that element's gain and interpolation history.
Grouped rendering requires stable slots and generations.

[RoarSource.ps1](RoarSource.ps1) defines the upstream commit and [seven
ordered patches](patches/README.md). [Build.ps1](Build.ps1) checks the
product tree at `work/roar-product-1.2.1` before the offline Cargo build.
The [headphone path](../binaural-renderer/README.md) uses Merula's own
renderer independently of ROAR OBR.

## C ABI contract (v0.2.0 / ABI v2)

`nsp-croksor` `0.2.0` introduces **ABI v2**, a breaking C ABI cleanup that removes 12 unreferenced prototype and notebook-audition `extern "C"` exports from `nsp_croksor.dll`. The authoritative machine-checked export manifest is [abi-exports.json](abi-exports.json).

### Supported exports

The DLL exposes 59 core symbols. Product builds enable `aoip-output` for a total of 72.

- **Output DSP (7):** `nsp_output_dsp_create`, `nsp_output_dsp_process`, `nsp_output_dsp_set_convolution`, `nsp_output_dsp_destroy`, `nsp_convolution_validate`, `nsp_convolution_snapshot_create`, `nsp_convolution_snapshot_destroy`
- **Offline packet rendering (3):** `nsp_packet_create`, `nsp_packet_render`, `nsp_packet_destroy`
- **Pipeline creation & lifecycle (11):** `nsp_pipeline_create`, `nsp_pipeline_create_with_position_mapping`, `nsp_pipeline_create_spatial`, `nsp_pipeline_create_layout`, `nsp_pipeline_create_live`, `nsp_pipeline_create_lsac_live`, `nsp_pipeline_create_unified_v2`, `nsp_pipeline_create_unified_v3`, `nsp_pipeline_progress`, `nsp_pipeline_finish`, `nsp_pipeline_destroy`
- **Pipeline input & lane control (6):** `nsp_pipeline_submit`, `nsp_pipeline_submit_timed`, `nsp_pipeline_input`, `nsp_pipeline_submit_input_leased`, `nsp_pipeline_request_primary_lane`, `nsp_pipeline_unified_stats`
- **Binaural headphones (16):** the frozen `NativeBinauralConfig` v4 ABI remains unchanged. The core exports include `nsp_pipeline_binaural_capabilities`, `nsp_pipeline_create_binaural_live`, `nsp_pipeline_set_head_pose`, `nsp_pipeline_update_binaural_config`, `nsp_pipeline_binaural_metrics`, the v1 TLV extension (`nsp_pipeline_prepare_binaural_ext_v1`, `nsp_pipeline_commit_binaural_ext_v1`, `nsp_pipeline_discard_binaural_ext_v1`), HpTF snapshot v1 (`nsp_hptf_snapshot_create`, `nsp_hptf_snapshot_prepare`, `nsp_hptf_snapshot_commit`, `nsp_hptf_snapshot_discard`, `nsp_hptf_snapshot_destroy`) and the 10 Hz Binaspect readers (`nsp_pipeline_binaspect_read_v1`, `nsp_pipeline_binaspect_read_v2`, `nsp_pipeline_binaspect_iacc_read_v1`).
- **Pipeline output & telemetry (16):** `nsp_pipeline_set_output_sink`, `nsp_pipeline_set_pool_output`, `nsp_pipeline_set_native_pool_output`, `nsp_pipeline_set_native_pool_output_v2`, `nsp_pipeline_update_output_dsp`, `nsp_pipeline_set_output_convolution`, `nsp_pipeline_prepare_output_reload`, `nsp_pipeline_commit_output_reload`, `nsp_pipeline_discard_output_reload`, `nsp_pipeline_set_test_signal`, `nsp_pipeline_set_hardware_volume_db`, `nsp_pipeline_telemetry_enable`, `nsp_pipeline_telemetry_read`, `nsp_pipeline_tap_read`, `nsp_pipeline_object_tap_read`, `nsp_pipeline_post_dsp_levels_v1`
- **`aoip-output` feature exports (13, enabled in product builds):** `nsp_aoip_route_create`, `nsp_aoip_route_destroy`, `nsp_aoip_route_select`, `nsp_aoip_standby_create`, `nsp_aoip_standby_destroy`, `nsp_aoip_standby_status`, `nsp_aoip_standby_status_v2`, `nsp_aoip_standby_levels_v1`, `nsp_aoip_standby_first_error_v1`, `nsp_aoip_standby_slow_flows_v1`, `nsp_pipeline_set_aoip_output`, `nsp_pipeline_set_aoip_route`, `nsp_pipeline_aoip_fault`

### Post-DSP output levels

`int32_t nsp_pipeline_post_dsp_levels_v1(void *pipeline, PostDspLevels *out)` reads the native writer's interleaved PCM after processing and before publication. This includes bypassed audio, renderer tails and the valid portion of each DSP drain block. The measurement precedes device resampling, volume, format conversion and playback. It reports **sample peaks**. Use a separate reconstruction meter to measure true peaks.

Windows x64 uses a 24-byte, 8-byte-aligned C struct. Each pipeline publishes a snapshot every 4,800 frames (100 ms at 48 kHz) and one final short window, if present, at EOF.

| Offset | C field | Meaning at the end of the reported window |
| ---: | --- | --- |
| 0 | `uint64_t frames` | Cumulative output frames |
| 8 | `uint64_t over_frames` | Cumulative frames with any channel strictly outside ±1, counting each frame once |
| 16 | `float peak` | Maximum absolute sample across all channels in the latest window, linear |
| 20 | `float max_peak` | Maximum absolute sample across all completed windows, linear |

Return value 0 indicates success. Missing exports on older DLLs, unavailable snapshots, no native output pool, and no completed window mean **unknown**. A nonfinite sample invalidates the reading for the rest of that pipeline's lifetime. Failures return nonzero and leave the output unchanged. A valid silent window has positive `frames` and a zero `peak`. Serialize queries with finish and destruction. The last snapshot remains readable after finish until the pipeline is destroyed.

### Binaural controls

`nsp_pipeline_binaural_capabilities()` returns a 32-bit mask. Bits 0 through 6 retain their existing meanings. Bits 7 through 12 advertise bounded TLV transport, opaque stereo HpTF snapshot v1, 10 Hz Binaspect v1, low-latency mode, 10 Hz Binaspect v2, and live DRR steady-state FR compensation and preference tilt independently. Require the corresponding bit before requesting an extension. Treat a missing symbol as zero and ignore unknown bits. `lowLatencyMode = "jit"` currently performs four 120-frame internal pose-resampled slices within each 480-frame transport packet. It does not perform four DAC-paced sink handoffs.

`nsp_pipeline_create_binaural_live` creates a stereo renderer and returns a null handle on failure. Creation prepares the selected decoder and profiles on the control thread. The first call can take longer while preparing the default measured SADIE II H7 profile. A supplied local HRIR SOFA replaces H7. An invalid profile fails creation. Directional rooms accept `SingleRoomMIMOSRIR` SOFA and 32-bit Impulcifer (16 tracks) or HeSuVi (14 tracks) WAV. Four-channel 48 kHz WAV in LL, LR, RL, RR order retains the stereo matrix path. A pipeline closed before its first rendered block produces no renderer tail.

The headphone engine receives 480 source frames per block at 48 kHz. The selected device rate belongs to the output backend. The headphone pipeline supports native device output and rejects both AoIP bindings.

The v1 TLV envelope keeps the v4 base configuration frozen. Tag `0x80000001`
contains the existing v1-v4 payload, `0x00000002` toggles Binaspect, and
`0x80000003` selects HpTF compensation policy `0` (automatic), `1` (bypass in
BRIR mode), or `2` (always apply). Unknown required tags fail closed with
`-110`. Unknown optional tags are skipped after the bounded length and pointer
checks. Duplicate tags and malformed entries return `-111`.

Tag `0x80000005` carries a little-endian `f32` in the inclusive range `0.0`
through `1.0` for live DRR steady-state FR compensation. Its committed value
is applied by the audio thread without changing the frozen NativeBinauralConfig
v1-v4 layout.

Tag `0x80000006` carries a little-endian `f32` in the inclusive range `-1.2`
through `0.6` for the optional preference tilt in dB per octave. Non-finite
values and values outside that range return `-111`.

Tag `0x80000004` selects `lowLatencyMode`. HpTF snapshots accept `taps == 0`
to clear the current slot or `2..=65,536` taps. A one-tap snapshot is rejected.

HpTF snapshot v1 accepts immutable stereo 48 kHz impulse responses up to 65,536
taps. A zero-tap snapshot clears the slot. Preparation clones the bank on the
control thread, and commit publishes it through the same writer handoff used by
the output pool. The 10 Hz Binaspect readers export the frozen 2,488-byte v1 native snapshot and
the 2,496-byte v2 snapshot, which appends four explicit metrics at offset 2,488.
Scheduler packets use authenticated `NSPB` framing. Version 1 is 2,492 bytes with
its strict zero 8-byte trailer. Version 2 is 2,500 bytes and appends the metric
bytes after that preserved v1 prefix. Both are independent of the existing
`NSPL` and `NSPR` reports.

Creation, standalone updates and the inner headphone payload of a coordinated reload use the same layout. The first two fields are `size` and `version` as unsigned 32-bit integers. Windows x64 callers use the following exact sizes and offsets.

| Headphone version | Bytes | Layout and interpretation |
| --- | --- | --- |
| 1 | 88 | The original layout has `sofa` at offset 72 and `brir` at 80. Selects BiMagLS and enables near-field distance variation filtering (DVF). |
| 2 | 96 | Keeps the original fields and appends two unsigned 32-bit integers. `decoder` at offset 88 accepts 0 for MagLS-PC or 1 for BiMagLS. `near_field_dvf` at 92 accepts 0 for disabled or 1 for enabled. |
| 3 | 104 | Appends `uint32_t flags` at 96 and `uint32_t prediction_us` at 100. Set flags to 1 for timed creation or 2 for full profile replacement. |
| 4 | 112 | Appends `float decay_trim_s` at 104 and a zero `uint32_t reserved` at 108. Requires a directional room and a finite nonnegative limit. Flags 0 and 1 create an untimed or timed renderer. Flag 2 replaces the profiles and limit during playback. |

Timed creation keeps the 480-frame transport and processes four 120-frame views. Supply an estimated device and processing delay in `prediction_us`, from 0 to 15,000. The renderer adds the current slice offset and limits prediction to 15 ms. For all other requests set this field to zero. To change the tracking mode, create another pipeline.

Use `decoder = 1` and `near_field_dvf = 1` for the production defaults. Unknown values and mismatched headers fail validation. A decoder change requires a new pipeline. This includes sending a version 1 update to a pipeline created with MagLS-PC.

On a live binaural handle, the following calls return zero on success. A failed call leaves the previous settings, pose or caller's metrics buffer unchanged. Serialize control calls with pipeline setup, finish and destruction. Supply aligned, valid buffers that remain accessible for the duration of each call.

- `nsp_pipeline_set_head_pose` takes an XYZW quaternion and position in metres, both in right/front/up axes. Use monotonic Windows QPC nanoseconds for the acquisition timestamp. Future samples and stale active samples are rejected. A zero timestamp means that pose age is unavailable. Set flag bit 0 for active tracking, bit 1 for translation and bit 2 for a recenter pulse.
- `nsp_pipeline_update_binaural_config` accepts scalar changes in a v1/v2 payload with both paths null. This preserves the tracking clock, loaded profiles and decay setting. With tracking enabled, large edits to the number of direct sources migrate up to two existing slots per packet until the requested limit is reached. BRIR mode requires a prepared room.
- For a file change, submit the complete pair of local UTF-8 paths with flag 2. A null `sofa` selects H7 and a null `brir` removes the room. Use v3 to clear the optional decay limit. Keep strings valid through preparation. This call does file I/O and filter preparation on the caller's thread. Run it off the audio thread. The scheduler uses a background worker and the coordinated reload below.
- `nsp_pipeline_binaural_metrics` reads the most recent rendered block. It returns an error before the first successful block or if the snapshot is unavailable. The 40-byte metrics payload reports the age of the pose consumed by that block, measured at query time. Zero denotes an inactive or untimed pose. Timed poses report at least one microsecond.

For a coordinated reload, the DSP argument to `nsp_pipeline_prepare_output_reload` accepts either the existing DSP `Config` v3 or a 24-byte v4 `NativeOutputReloadConfig` containing `size`, `version`, a pointer to the v3 DSP config and a pointer to the binaural config, in that order. Use v4 for simultaneous binaural and DSP changes, with an optional convolution snapshot. Preparation returns `-109` for invalid or unavailable binaural settings, or a typed profile error code when SOFA/BRIR preparation fails: `-112` (SOFA path/read failure), `-113` (SOFA exceeds 128 MiB limit), `-114` (SOFA parse/load failure), `-115` (BRIR path/read failure), `-116` (BRIR exceeds 128 MiB limit), `-117` (decay trim unsupported on 4-channel WAV), `-118` (unsupported BRIR WAV channel count), and `-119` (BRIR parse/calibration failure). Older DLLs reject the v4 header. Other DSP calls continue to use v3.

The pipeline serializes coordinated commits and standalone configuration writes on the control thread. The inner headphone version is independent of the outer v4 envelope. A newer successful change can supersede an outstanding file preparation. Commit consumes that handle and returns `-109` before publishing any part of the stale update. A rejected or discarded preparation leaves the running profiles intact. A replacement waits for the incoming response to warm up, then blends for 960 frames. The renderer and output writer each pick up changes at their own block boundaries. If audio is already queued, the first source frame processed with the new settings can differ between stages.

### Migration from v0.1.0 (ABI v1)

| Removed symbol (`0.2.0`) | Migration path |
| --- | --- |
| `nsp_create`, `nsp_destroy` | Use `nsp_packet_create` / `nsp_packet_destroy` (offline blocks) or `nsp_pipeline_create_live` / `nsp_pipeline_create_unified_v3` + `nsp_pipeline_destroy` (live pipeline). |
| `nsp_add`, `nsp_remove`, `nsp_position`, `nsp_render` | Pass per-block elements and coordinates to `nsp_packet_render` (offline) or `nsp_pipeline_submit_input_leased` with a configured output sink/pool (live). |
| `nsp_pipeline_submit_input`, `nsp_pipeline_submit_input_timed` | Call `nsp_pipeline_submit_input_leased` with a nonzero lease ID in the low 63 bits. The high bit marks a discontinuity. Use `capture_ns = 0` for untimed data. |
| `nsp_pipeline_create_unified` | Call `nsp_pipeline_create_unified_v2` (explicit layout `code` and optional `UnifiedUpmix*`) or `nsp_pipeline_create_unified_v3` (adds `spatial_profile`). |
| `nsp_pipeline_create_notebook_live`, `nsp_pipeline_create_notebook_live_v2`, `nsp_pipeline_create_notebook_lira_live` | Call `nsp_pipeline_create_lsac_live` (with optional LIRA `renderer` DLL) or `nsp_pipeline_create_unified_v3` with explicit `filters`. |

### Export-table verification

- Source & manifest check: `python modules/croksor/Check-AbiExports.py`
- Unit tests: `python -m unittest discover -s modules/croksor -p "test_*.py"`
- Build-time PE/COFF DLL export-table check: `tools/Build-Product.ps1` invokes `Check-AbiExports.py --dll <nsp_croksor.dll> --readobj <llvm-readobj> --features aoip-output`, verifying that all 71 declared symbols are present, all 12 removed symbols are absent, and no undeclared `nsp_*` symbols are exported.
