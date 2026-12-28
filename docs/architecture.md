# Product architecture
<!-- Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md. -->

FSA owns the user session and spatial-mode arbitration. The Zig scheduler
coordinates startup, capture, rendering and shutdown. The web management
panel edits playback JSON through the scheduler.

Native spatial capture forwards object PCM and metadata through the Rust
receiver. Optional MFT decoding provides an additional spatial source.
Optional PCM capture and upmix feed the product pipeline. Croksor coordinates
input handoff, rendering, DSP and output. Its speaker backends are
[ROAR 1.2.1 with Merula's OLR patches](../modules/croksor/README.md#roar-speaker-rendering)
and LIRA. Output paths include Inferno AoIP,
the integrated ASIO backend and stereo WASAPI for LSAC and headphones.

The [binaural renderer](binaural/ARCHITECTURE.md) takes object and bed data
directly from scene ingestion. The hybrid path renders foreground objects
through individual directional filters and decodes the bed and remaining
objects through a third- or fourth-order Ambisonic bus. LFE bypasses these
filters. Stereo calibration and limiting run at the 48 kHz source rate
before an ASIO or WASAPI adapter converts to the device clock. See the
[validation record](binaural/VALIDATION.md) for measured limits.

The Python telemetry service and Zig web host run separately from audio
processing. See the [runtime validation notes](runtime-details.md),
[binaural architecture and P0–P3 gates](binaural/ARCHITECTURE.md),
[upstream 3-branch full-stack audit](binaural/UPSTREAM-3BRANCH-AUDIT.md), and
[CI coverage](ci.md).


Session startup first initializes a temporary shared audio client for the target
endpoint, then checks its audio host. Capture layout refresh and native Hook
validation precede activation. The existing HT format-stability wait and active
format readback remain part of startup.

Recovery verifies the old session under the current controller's owner lease.
A replacement manager is not treated as an old process that must exit. An
orphan may be retired without claiming that the original endpoint snapshot was
restored. Locked tray interaction requests stop/verification and allows a later
start after cleanup. See the [user guide](user-guide.md) and
[developer contracts](development.md).
