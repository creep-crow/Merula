# Merula native scheduling and configuration host
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

See [product architecture](../../docs/architecture.md) for module boundaries
and the [CI guide](../../docs/ci.md) for validation scope. The older N05–N12
deployment notes describe historical builds.

## Responsibilities

Zig manages the FSA control protocol, session ownership, stop verification,
configuration validation, ASIO control, the resident AoIP process and the
user-level web host. The Rust writer applies output DSP. Zig's
`output_processing.zig` owns the configuration, timing and ABI definitions.

The product starts through FSA. Python and PowerShell still support
preparation, telemetry and Windows format selection and recovery.

## Rendering and device clocks

For `renderer: "binaural"`, keep the `7.1.4` compatibility preset. Native
input accepts the extended 8.1.4.4 bed and objects, and `deviceOutputLayout`
is `2.0`. Select fixed or unified input and stereo ASIO or WASAPI. LSAC
and AoIP are separate paths. The host checks bit 2 of Croksor's [capability
mask](../croksor/README.md#binaural-controls) before passing the version 2
headphone configuration. A coordinated DSP and headphone reload also
requires bit 1.

Rendering and DSP stay at 48 kHz. For binaural ASIO or WASAPI exclusive,
`sampleRate` selects 44100, 48000, 88200, 96000, 176400 or 192000 Hz. Shared
WASAPI maps the legacy 48000 setting to the system mix. Explicit non-48000
settings require a matching mix. The six-rate WASAPI path uses
`nsp_wasapi_open_v3`. Only 48000 settings can use older DLLs. A failed
v3 open returns an error without a second attempt under another format.

Read `deviceSampleRate` after startup and recovery. Compare it with
`requestedDeviceSampleRate` and `deviceRatePolicy`. A null request under
`system-mix` means Windows chooses the rate. A null observation means the
host has no current device reading. See the [device contracts](../audio-backends/README.md).

## Build

- Existing ASIO host: `powershell -ExecutionPolicy Bypass -File modules/zig-scheduler/Build.ps1`, output `build/zig-scheduler/merula-scheduler.exe`; pass `-TargetDirectory build/nsp-product` for the product location.
- AoIP supporting host/bridge: `powershell -File tools/Build-Product.ps1 -Python <python.exe>`.
- Use Zig 0.13.0 and matching builds of the host, bridge and device DLLs. The [build guide](../../docs/build.md) describes toolchain and ROAR preparation. The repository provides the Inferno source and the native capture and audio backend headers.

Build into a separate directory. Stop the session and exit FSA before replacing loaded DLLs.

## Run entry

| Command/Module | Current Use |
| --- | --- |
| Control CLI/`serve` | FSA sessions, status, protected stop and resume; mainly implements `control.zig/backend.zig` |
| `host` | Manage capture, rendering and output. Unified input combines spatial and PCM lanes in one Croksor pipeline using ROAR OLR or the binaural renderer. |
| `media-foundation` | Reports the Media Foundation controller result to `mft-status.json` in the scheduler runtime directory. |
| `standby-start` / `aoip-resident` | AoIP resident network host owned by FSA, mute without PCM |
| `resident-session` | Control the waiter and hook the capture session to the resident host; do not transmit PCM |
| `web-host` | Common permission status/configuration/static front end, default 127.0.0.1:8867, does not expose audio start and stop |
| `validate-playback --playback-config <absolute-json>` | Check the profile structure and report the effective configuration without opening devices or reading filter data. |
| `validate-playback --check-lsac-filter --playback-config <absolute-json>` | Check the selected [LSAC measurement filter](../../docs/lsac-adapter.md) offline. The result includes `lsacFilterChecked`, which is false for inactive profiles. |
| Backend `select-output` action | AoIP stream selection when running, does not equal backend hot switch; needs to match owner/session |

For configuration, see the [JSON Schema](playback.schema.json), [user guide](../../docs/user-guide.md) and [LSAC WASAPI example](playback.wasapi.example.json). `validate-playback` reports the core `outputLayout` and physical `deviceOutputLayout`. Re-establish the corresponding session or resident AoIP process after changing the output path. AoIP runtime selects streams using independent interfaces.

The general user directory is `%LOCALAPPDATA%/Merula`, and the default playback file is `playback.json`; the explicit FSA INI PlaybackConfig can be overridden, and the current AoIP candidate uses the same directory `output.json`. `--home` is used for explicit isolation, and the isolation test status cannot be used to pretend to be an actual user session.

Tray preflight and session start check the active `lsac.filterFile` or legacy
`notebookFilterFile` before starting the audio pipeline. For
`LsacFilterInvalid`, select the built-in stereo downmix or another 48 kHz, 12-input `NSPNBF01` matrix.
A reverb WAV cannot serve as an LSAC measurement. For `LsacFilterUnavailable`,
check the file permissions and select a local file outside linked folders.

## Validation and outstanding items

Use [Build.ps1](Build.ps1) for Zig tests, [Test-Scheduler.py](Test-Scheduler.py)
for host contracts and [Test-WebHost.py](Test-WebHost.py) for configuration
and web checks. See [AGENTS.md](../../AGENTS.md) for the required binaries and
test environment. The [binaural validation record](../../docs/binaural/VALIDATION.md)
distinguishes offline tests from live hardware and listening checks.

Current recovery, ownership, layout and regression contracts are maintained in the [developer guide](../../docs/development.md) and [user guide](../../docs/user-guide.md).
