# Windows 11 Physical Hardware Verification Plan — 400 Hz Head Tracking

This document defines the physical hardware verification protocol for the 400 Hz head-tracking stack on Windows 11. All offline software gates (unit tests, integration tests, stack-size audits, ABI export checks, and zero-allocation RT checks) are verified in CI; physical motion-to-sound (M2S) latency and hardware transport stability must be verified on target Windows 11 hardware using this protocol.

## Latency Target & Accounting Rule

- **Acceptance ceiling**: Total physical motion-to-sound latency **< 15 ms** (target **< 10 ms**).
- **No prediction deduction**: Feedforward angular-velocity prediction (hard-capped at 15 ms in `binaural-renderer/src/tracking.rs`) MUST NOT be deducted from reported physical M2S latency. Measure physical step-response latency with prediction lead set to `0 ms` (`prediction_lead_s = 0.0`) as the ground-truth baseline, and separately record perceived dynamic tracking accuracy with `DEFAULT_LEAD_S` enabled.

## Hardware Under Test

1. **CCTrack USB-CDC (400 Hz)**
   - Transport: Win32 serial (`\\.\COMx`, 921600 baud, 8N1), COBS framing, CRC-16/CCITT-FALSE, 24-byte `type=0x01` `QUAT` frames (`wxyz` + `u32 ts_us`).
   - Config: `binaural.headTracking = { "enabled": true, "source": "usb-imu", "device": "COMx" }`.
   - Verify startup warmup drops the first 6 buffered stale frames (~15 ms at 2.5 ms step) with zero initial azimuth jump.
2. **Supperware Head Tracker 1**
   - Transport A (Bridgehead OSC): Loopback UDP `127.0.0.1:9000` (or configured port), `Profiles.txt` paths (`/SceneRotator/quaternions`, `/quaternions`, `/orientation`, `/ypr`).
   - Transport B (USB-MIDI SysEx): 7-bit clean `0xF0 0x00 0x21 0x42 ... 0xF7` 14-bit quaternion / YPR / recenter packets.
   - Config: `binaural.headTracking = { "enabled": true, "source": "osc", "port": 9000 }`.
3. **OpenTrack Loopback UDP (Reference / Regression)**
   - Transport: Loopback UDP `127.0.0.1:4242`, strict 48-byte little-endian `f64[6]`.
   - Config: `binaural.headTracking = { "enabled": true, "source": "opentrack", "port": 4242, "axisInvert": 0 }`.

## Audio Output Modes

Run the full verification matrix under both low-latency Windows audio paths at 48 kHz:

1. **WASAPI Exclusive** — 128-frame buffer (2.67 ms per period).
2. **ASIO** — 64-frame and 128-frame buffers (1.33 ms / 2.67 ms per period).

## Measurement Procedure

1. **Impulse-to-Binaural Step Test (Physical M2S Latency)**:
   - Mount the tracker on a rigid rotary jig with an optical/piezo trigger synchronized to an audio capture interface (loopback + headphone coupler).
   - Render a continuous 4 kHz front-center object (`[0, 1, 0]`) in `DynamicHybridSpatial` mode.
   - Apply a calibrated 45° yaw step and record both the mechanical trigger channel and the binaural L/R output.
   - Measure `t_m2s = t_ild_50pct - t_trigger` with prediction disabled (`0 ms`). Confirm `t_m2s < 15 ms` (target `< 10 ms`) in both WASAPI Exclusive 128-frame and ASIO modes.
2. **400 Hz Sub-Block Continuity**:
   - Perform continuous ±60° sinusoidal yaw sweeps at 1 Hz and 2 Hz.
   - Inspect `telemetry-routing.json`:
     - `binauralMetrics.age_us` remains `< 5000` µs during steady 400 Hz streaming.
     - `headTracking.fresh == true`, `headTracking.fault == false`, `headTracking.rejected == 0`.
   - Verify zero zipper noise, zero audible clicks, and zero RT callback xruns/dropouts.
3. **Recenter (`RECENTER` bit 2) & Disconnect Recovery**:
   - Rotate head +45° yaw, trigger hardware recenter; verify front-center object re-aligns to 0° ILD/ITD without discontinuity.
   - Unplug USB-CDC / stop UDP sender while rotated +60°; verify stale-packet timeout (~250 ms) engages smooth bounded-rate SLERP return-to-center (no 10 ms whip-back).
   - Reconnect tracker; verify clean recovery without restarting the audio pipeline.
4. **Rest Stability & Micro-Motion**:
   - Leave tracker stationary on a desk for 60 seconds; verify zero orientation jitter (no audible image drift or flutter).
   - Apply a 0.3° physical yaw nudge; verify immediate ILD/ITD response (confirming zero 1.0° deadzone).
