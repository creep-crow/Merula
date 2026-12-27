# Streaming vocal separation backends

## Product PCM upmix

Enable `wasapiUpmix.enabled` in a unified ROAR OLR 7.1.4 profile with PCM capture. The product build with `-WasapiUpmix` builds FreeSurround 480/240 and the CPU Joint DLL. The Web form looks for `build/semantic-joint480-cpu/NSP.Joint480.dll`, `build/freesurround-mature480/NSP.FreeSurround.dll`, and `work/stemgen-vocal/vocals.onnx`.

Build CPU Joint with `Build-JointLive.ps1 -Cpu`. Its OpenVINO SDK defaults to `work/joint-cpu-deps/openvino`, with C headers in `include` and the import library, CPU runtime, and TBB DLLs in `libs`. The validated SDK is OpenVINO 2026.4.0. Use `tools/lsac/Extract-JointVocalModel.py` with ONNX to extract the Joint-compatible vocal branch from the published StemgenRT v0.7.0 independent graph. The tool verifies the source hash and tensor contract. Keep the upstream weights notice and attribution with the local model.

Build the general DirectML path with `Build-JointLive.ps1 -DirectML`, or use `-OrtCpu` for ORT CPU. Supply local ORT headers and DLLs through `-OrtInclude` and `-OrtRuntime`. DirectML selects a hardware adapter and uses ORT CPU if device/session initialization fails. Use `-Gpu` or `-PortableNpu` for explicit OpenVINO GPU/NPU builds; no backend switch retains the shared-output NPU variant. Select the primary library with `wasapiUpmix.dllPath` and the standby with `cpuFallbackDll`. The runtime reports the actual backend. Development dependencies are prepared separately from installer download and setup.

An explicitly configured `cpuFallbackDll` remains available for builds with a separate primary backend. Outstanding tickets retain their original backend, and blocks that miss the deadline use original PCM. See [playback configuration](../zig-scheduler/playback.schema.json) and [runtime architecture and validation](../../docs/runtime-details.md).

## Earlier diagnostic backends

The combined low-latency candidate now uses FS480/H240, dual workers, shared
NPU output leases and fixed bindings. Reproduce with the deadline runner's
`-Merged480Sweep`. See `docs/research/nsp-merged480-latency-20261104.md` for
correctness, source-clock deadlines versus post-arrival processing budgets,
and the current prototype/live-integration boundary.

Experimental joint-pipeline work now includes a second CPU residual/FS worker
and optional NPU-context-owned tensor/output-lease support. These are standalone
probe build flags, not a silent change to the loaded separator DLL. See
`docs/research/nsp-dual-worker-shared-npu-20261104.md` for measured scope and
memory-lifetime validation.

OpenVINO runtime is Apache-2.0; retain its packaged notices under `work/npu-python/openvino*`. Stemgen software/SRC and model weights retain their original, separate licenses (weights CC-BY-NC-SA-4.0). No combined binary redistribution is performed by this local audition. Lower system power or fan noise has not yet been established by these timing tests.
