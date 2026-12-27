# Merula
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

English · [简体中文](README.zh-CN.md)

Merula brings Windows spatial audio playback and speaker calibration into one multichannel session. Route spatial objects and PCM to your playback system, test individual speakers, adjust filters and compare presets.

[User guide](docs/user-guide.md) · [Build guide](docs/build.md) · [Releases and corresponding source](https://github.com/creep-crow/Merula/releases) · [Licensing](LICENSING.md)

## Tune during playback

- Check routing with pink noise, white noise or a sine wave. Lower the listening level first. Mute, invert polarity or temporarily solo a channel.
- Set up to 16 parametric EQ bands per global or channel group. Import supported REW and Equalizer APO filter statements.
- Apply multichannel FIR convolution on ASIO and AoIP outputs using 48 kHz impulse responses of up to 65,536 taps per channel.
- Save and switch presets. Compatible DSP edits can be applied live. Changes to devices and layouts require a session restart.

## Builds and settings

This branch uses the Merula identity. Historical NativeSpatialPipe preview downloads predate this version. Follow the build guide for development. Windows staging ZIPs require external runtimes. Extract into a clean directory and keep the upstream installation separate.

The desktop entry point is `Merula.exe`. User settings (`merula.ini`, `playback.json`) and logs (`merula.log`) default to `%LOCALAPPDATA%\Merula` (migrating any existing `<install-dir>\merula.ini` on first launch). Merula leaves upstream settings alone. Review device paths when importing presets and stop the other product's audio session before switching.

## Explore the visualizer

You can explore the Spatial Audio Observatory with simulated objects and meters before setting up a device. From the source directory containing `modules` and `contracts`, run the read-only preview server with Python 3.

```powershell
python .\modules\visualization-frontend\serve.py
```

Open [the demo](http://127.0.0.1:8865/#demo) in a browser. Press Ctrl+C in the terminal to stop the server. The demo uses simulated data and does not start audio capture.

For a configured runtime, use **Open Web UI** or **Configuration** in the Merula tray menu. The Observatory opens in live mode and shows the connection state when telemetry is unavailable. From the Configuration page you can start, stop, and restart sessions (including **Save & restart** for structural playback changes), apply supported DSP changes live, edit **Auto-switch rules** stored in `merula.ini` with live reload, switch interface language (`EN / 中文`) live across both browser and tray, and inspect canonical `%LOCALAPPDATA%\Merula` paths.

## Audio paths

| Path | Behavior |
| --- | --- |
| Capture and rendering | PCM input at 44.1, 48 or 96 kHz feeds the 48 kHz renderer. Speaker paths retain the 7.1.4 fold for supported extended layouts. Croksor integrates the patched ROAR 1.1 renderer. LIRA is an alternative backend. |
| [Binaural headphones](modules/binaural-renderer/README.md) | Select Binaural with a stereo WASAPI or ASIO output. The renderer accepts spatial objects and extended bed positions directly. L/R calibration is applied after rendering. Check [validation results](docs/binaural/VALIDATION.md) for tested profiles and limits. |
| ASIO | Use the device manufacturer's driver. Clock tracking accounts for underruns, and output ramps smooth transitions into and out of silence. |
| Inferno AoIP | Configure the receiver subscriptions for your network. Adaptive resampling compensates for clock differences between endpoints. |
| WASAPI | The experimental LSAC path renders 7.1.4 to stereo using a measurement filter matched to your setup. Exclusive mode accepts periods of 128–1920 frames. |
| Output processing | The limiter uses true-peak detection. Integer conversion to 16-bit output applies TPDF dither. |

See the [routing guide](docs/user-guide.md), [LSAC requirements](docs/lsac-adapter.md) and [runtime architecture](docs/runtime-details.md) for details.

## Build from source

Prepare the pinned dependencies in the [Windows build guide](docs/build.md). From the repository root, use an x64 Python executable on Windows.

```powershell
./tools/Build-Product.ps1 -Python (python -c "import sys; print(sys.executable)") -MediaFoundation -PcmCapture -BrowserIdentity -Wasapi
```

The build stages the scheduler and web assets under `build/nsp-product` and Merula under `build/fsa-integration/bin`. Keep the source tree and prepared dependencies available. Browser identity uses Node.js from `PATH` or `-NodeExe`. The optional `-WasapiUpmix` build requires OpenVINO. Inference models and LSAC measurement filters are supplied separately.

![Merula architecture](docs/assets/architecture.svg#gh-light-mode-only)
![Merula architecture](docs/assets/architecture-dark.svg#gh-dark-mode-only)

## Credits and licensing

Merula is an independent derivative of [BestGreed/NativeSpatialPipe](https://github.com/BestGreed/NativeSpatialPipe), maintained by creep-crow and contributors. The combined application is distributed under [GNU GPL version 3](COPYING). Individual Apache-2.0 works and third-party components retain their original grants. See [license scope](LICENSING.md), [NOTICE](NOTICE), [modifications](MODIFICATIONS.md) and [third-party notices](THIRD_PARTY_NOTICES.md).
