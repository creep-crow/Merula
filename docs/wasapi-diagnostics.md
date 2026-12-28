# WASAPI device output and tracing
<!-- Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md. -->

The optional native WASAPI sink accepts interleaved 48 kHz stereo float PCM from a host using the output-pool ABI. It can open an explicitly selected render endpoint in shared or exclusive mode. The sink keeps a bounded FIFO between PCM publication and device writes.

## Build

From the public checkout root, set `NSP_LLVM_BIN` as described in the [Windows build guide](build.md).

```powershell
./modules/audio-backends/Build-Wasapi.ps1 -LlvmBin $env:NSP_LLVM_BIN
./modules/audio-backends/Build-Wasapi.ps1 -LlvmBin $env:NSP_LLVM_BIN -DiagnosticTrace -TargetDirectory build/audio-backends/wasapi-trace
```

These commands build the standalone backend. Using it for playback requires a host that supplies the output-pool callbacks and a render endpoint. The product scheduler can select this backend for LSAC and binaural stereo output.

## Source and device clocks

The binaural host passes the selected rate to `nsp_wasapi_open_v3`. Exclusive mode requests 44,100, 48,000 or 96,000 Hz. A shared request of zero follows the Windows stereo float mix at any of the three rates. The scheduler maps the legacy shared setting of 48,000 to zero. A shared request of 44,100 or 96,000 requires a matching mix. The earlier entry points retain their original format limits.

Read `receivedFrames` as source frames and `writtenFrames` as submitted device frames. Compare elapsed times using the rate for each segment and account for clock tracking. At zero drift, 480 source frames correspond to 441, 480 or 960 device frames. After a reopen, wait for a fresh endpoint reading. A request or a previously observed rate cannot establish the current hardware format.

The Observatory signal path at `/v1/routes/native-route/signal-path` reports `rendererDelayFrames` and `resamplerLookaheadSourceFrames` in 48 kHz source frames. `rendererDelayMs` and `resamplerLookaheadMs` use the same source clock. `deviceBufferMs` converts `deviceBufferFrames` using the current device rate. Zero is a valid value. A missing measurement is `null`. The renderer reference and the resampler lookahead exclude the output limiter and do not establish end-to-end latency.

## Read a trace

While a host is using the diagnostic DLL, pass that process ID to the reader.

```powershell
$hostPid = 1234
./build/audio-backends/wasapi-trace/Read-WasapiTrace.exe $hostPid > build/audio-backends/wasapi-trace/trace.csv
```

Replace `1234` with the host process ID. The bounded local shared ring records QPC ticks, thread and processor IDs, and frame counts. The device-side records cover FIFO publication, buffer requests and completed writes. Subtract the written frame count from the corresponding request size to find a zero-filled interval. The reader snapshots the ring while the host is running. The ring stores timing metadata only.
