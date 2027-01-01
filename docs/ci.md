# Public CI scope
<!-- Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md. -->

The Windows workflow validates the cleaned public checkout using the current
`modules/` ownership and `tools/Build-Product.ps1` entry point. It is independent
of downstream development builds. Push and pull request validation runs on
public `main` and `alphadev`. Manual dispatch remains available, with read-only
repository permissions.

## Jobs and inputs

A fast Linux workflow (`.github/workflows/lint.yml`) runs two parallel jobs on
`ubuntu-latest` with commit-pinned actions and read-only permissions without
waiting for the Windows build, and also exposes `workflow_call` so release
workflows can reuse the same Linux lint and cross-platform test gate:

- `lint`: caches pip wheels keyed on `tools/ci/requirements-lint.txt`, installs
  pinned `pre-commit==4.7.0` with
  `python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-lint.txt`,
  runs `tools/ci` unit tests
  (`python -m unittest discover -s tools/ci -p 'test_*.py' -v`, including
  `test_workflow_pip_hashes.py` which verifies every workflow `pip install` uses
  `--require-hashes --only-binary=:all: --no-deps` and keeps
  `tools/ci/requirements-lsac-tests.txt` aligned with
  `modules/lsac-capture/upstreams.lock.json`, and
  `test_workflow_action_pins.py` which verifies every non-local `uses:` entry
  across `.github/workflows/*.yml` pins a full 40-character lowercase commit SHA
  with a trailing `# vX.Y.Z` version comment while allowing local `./` reusable
  workflow calls), Croksor ABI
  export tests
  (`python -m unittest discover -s modules/croksor -p 'test_abi_exports.py' -v`),
  validates `.github/workflows/*.yml` with `actionlint`, and runs
  `pre-commit run --all-files` (enforcing file hygiene, `ruff check`,
  `ruff format --check`, `biome-lint` for semantic JavaScript linting via root
  `biome.json`, `tools/Check-MarkdownEncoding.py`, `js-syntax-check` via
  `node --check` on first-party `.js`/`.mjs` files, and
  `tools/ci/Verify-Candidate.py`).
- `cross-platform-tests`: runs the six zero-dependency cross-platform suites
  (`python -m unittest discover` for `modules/croksor`, `tools/edid-probe`,
  `modules/visualization-contract`, and
  `tools/capture-profile/test_pe_helpers.py`; `NPM_CONFIG_UPDATE_NOTIFIER=false npm run
  test:offline` in `modules/visualization-frontend`, including `test-contrast.js`
  and `test-spatial-pattern.js` (which skips its optional replay fixture when
  absent) and excluding `test-navigation-fixture.js`; and
  `node --test modules/browser-identity/atomic-file.test.mjs modules/browser-identity/media-internals-cache.test.mjs modules/browser-identity/worker-agent.test.mjs`), then installs
  cached, hash-locked `numpy==2.5.4` via
  `python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-lsac-tests.txt`
  (keyed on `tools/ci/requirements-lsac-tests.txt` and matching
  `modules/lsac-capture/upstreams.lock.json`) and executes all 25 Python test
  modules in `modules/lsac-capture/tests/` via
  `PYTHONPATH=modules/lsac-capture python -m unittest discover -s
  modules/lsac-capture/tests -p 'test_*.py' -v` (skipping only the Windows
  `WinDLL` mutex ownership test in `modules/lsac-capture/tests/test_rig.py` on
  non-Windows).

The Windows workflow pins its actions by commit and prepares the recorded
LLVM-MinGW, Zig and Rust toolchains (including `rustfmt` and `clippy`), MinHook
and [ROAR 1.2.1 with seven OLR patches](../modules/croksor/patches/README.md).
`Prepare-Windows.ps1` and the standalone Croksor build share the pin and
ordered patch list in [RoarSource.ps1](../modules/croksor/RoarSource.ps1).
Both Cargo build scripts use [Stage-CargoRuntime.ps1](../tools/Stage-CargoRuntime.ps1)
to give Croksor and the native receiver independent DLL files. The scheduler
rejects hard-linked modules even in unelevated developer runs. A runtime copy
and its Cargo cache entry must have equal bytes and separate file identities.
The Core suite runs `Test-PrepareWindows.ps1` against disposable local Git
repositories (including patch reversal, failed refresh, checkout drift and
active-lock cases) and `tools/ci/Test-InstallLayoutStage.ps1` to verify
disposable install-layout staging. Cargo fetch and build use lockfiles and the same
registry configuration. Before building, `tools/ci/Lint-Windows.ps1` enforces
`cargo fmt --check`, `cargo clippy --all-targets --no-deps --locked --offline -- -D warnings`
on the first-party Cargo manifests (running both default features and
`--features aoip-output` on `modules/croksor/Cargo.toml`), `zig fmt --check`
on `modules/zig-scheduler` and `tools/asio-output/Test-HostAbi.zig`, and
PowerShell syntax checks on first-party `.ps1` scripts. First-party C and C++20
builds and test suites enforce `-Wall -Wextra -Werror` via
`tools/Get-NativeWarningFlags.ps1` (and `NATIVE_WARNING_FLAGS` in
`tools/asio-output/_asio_harness.py`), compiling vendored objects separately
without `-Werror` and passing third-party include directories via `-isystem`.
Builds then use their prepared offline cache. See [AGENTS.md](../AGENTS.md)
for the local setup and suite commands.

### Offline renderer contracts

With the Windows toolchain and patched ROAR checkout prepared, run these
two Core checks from the repository root with Python assertions enabled.

```powershell
python modules/croksor/Test-GainReuse.py
python modules/croksor/Test-ZeroGain.py --kernel-only
```

The first compares cached and uncached object gains across six motion
patterns, including cache eviction and recovery after rejected metadata.
The second compares the patched gain kernel with the original file at the
pinned ROAR commit. It checks 172,800 cases, permits either sign of zero
and checks guard samples around each output plane. The separate DLL
comparison requires independent reference and candidate builds and is
outside `--kernel-only`.

The Croksor integration test [decoded_elements.rs](../modules/croksor/tests/decoded_elements.rs)
feeds the same decoded order 0–4 Ambisonic, bed and object planes to ROAR
and the headphone renderer. Each renderer's mix is checked against the sum
of its isolated elements. This exercises decoded PCM input only.

The Binaural suite runs offline Rust tests for the renderer, Windows
profile loader and CPU dispatch library. It covers the built-in SADIE II
H7 profile, repeats library tests with the portable kernels forced, and
checks both feature sets of the dispatch library. The synthetic SOFA
holdout compares ear assignments and reports directional errors separately
from diffuse power. Tests needing additional local SOFA files and the dense measurement runs are separate
from hosted CI. See the [phase evidence](binaural/VALIDATION.md) for their
inputs and results. The [acoustic measurement runner](../tools/ci/Measure-BinauralAcoustics.py)
retains all 33 logs and verifies the input hashes and coverage of the
measured and interpolated grids. For documentation reviews, pass
`--verify-only` with the original input and output paths to recheck
the saved run against the current case definitions and raw logs. This
read-only check covers the original binaries. Rebuild and measure again
after renderer changes. G4 tests integrated power in 38 overlapping
one-ERB bands at every 48-frame window. The maximum excess loss in each ear
and route must stay below 1.5 dB. G5 uses analytic integration over
13 full ERB bands between 2 and 4 kHz with a 1.5 dB limit. The 5 Hz tone grid, narrow dips and gain
above the louder endpoint remain visible as diagnostics. For a single
witness, run `measure_motion --suite handoff-probe --point AZ_DEG EL_DEG HZ`
with the matching decoder and order. Compare the tone and its 1 ERB
neighborhood over 1, 10 and 20 ms before changing the renderer.
Use `measure_motion --suite endpoints --raw` to compare the two stationary
paths over the measured sphere. Report the distribution of level and
interaural differences separately from handoff and diffuse power.
Run the [single-CPU timing matrix](../tools/ci/Measure-BinauralTiming.py)
separately. It records 16 cases and fails on any block at or above 2 ms. Its Windows
`--paced --mmcss` mode runs the benchmark thread in the same scheduling
class as the unified renderer. It records wake latency separately and
also fails if that delay plus rendering reaches the 10 ms period. Both
modes are silent and run outside hosted CI.

Core also reads the unstripped x64 Croksor DLL with LLVM to check the
combined first-party render stack against 16 KiB. This static estimate
includes the thread wrapper and render worker. It excludes OS, runtime and
external FFT frames, ingress polling and the separate writer.

### Windows build and test coverage

The Windows candidate workflow (`.github/workflows/windows-build.yml`) splits
validation into six standalone jobs while preserving a single
`source-and-contracts` status check for branch protection (`push` and
`pull_request` run all shards and reject skipped shards, while
`workflow_dispatch` selects affected shards incrementally):

- `changes` (`ubuntu-latest`): detects affected validation shards and outputs
  `run_build`, `run_core`, `run_rust_offline`, and `run_native_cpp`. On `push`
  and `pull_request`, all four flags are enabled so every shard runs. On
  `workflow_dispatch`, it compares `HEAD` against the latest full green run on
  the branch to select affected shards incrementally, and runs
  `tools/ci/Verify-Candidate.py` and `tools/Check-MarkdownEncoding.py .`
  directly when `run_build` is `false`.
- `build-and-lint` (`windows-2022`, `needs: changes`): runs pre-build
  source/boundary (`tools/ci/Verify-Candidate.py`) and Markdown checks,
  restores pinned toolchains, Cargo registry, and build-scoped incremental
  Rust/Zig caches, prepares `tools/ci/Prepare-Windows.ps1 -Stage All`, runs
  `tools/ci/Lint-Windows.ps1`, builds the core product, MFT, PCM, browser
  backend, WASAPI (`tools/Build-Product.ps1 -SkipCroksorTests`), and
  FreeSurround 480/240, re-verifies the source manifest, uploads the built
  runtime outputs (`build/nsp-product/` and companion test binaries) as a
  short-lived run-scoped artifact (`retention-days: 1`) for `test-core`, and
  preserves build logs as
  `public-windows-logs-build-and-lint-<run_id>-<run_attempt>`.
- `test-core` (`windows-2022`, `needs: [changes, build-and-lint]`): runs
  `tools/ci/Test-Candidate.ps1 -Python $env:MERULA_CI_PYTHON -Suite Core -ReuseBuiltScheduler -SkipCrossPlatform`
  with shard-scoped incremental caches and run/attempt-scoped logs
  (`public-windows-logs-core-<run_id>-<run_attempt>`). It downloads the built
  product outputs, caches pip wheels keyed on
  `tools/ci/requirements-windows-schema.txt` (`~/AppData/Local/pip/Cache`),
  installs `jsonschema==4.26.0` via
  `python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-windows-schema.txt`
  for the playback fixtures tested by the scheduler, runs the `Core` helper
  regression tests (`tools/Test-ResolveLlvmBin.ps1`,
  `tools/Test-DownloadSofaCatalog.ps1`,
  `tools/ci/Test-PrepareWindows.ps1`, and
  `tools/ci/Test-InstallLayoutStage.ps1`), runs the full
  Croksor unit and integration test suite once with `--features aoip-output`
  under `[profile.test]` (`opt-level = 3`, `debug-assertions = true`,
  `overflow-checks = true`, skipping the `#[ignore]` external-model test)
  plus a focused default-feature library build check
  (`cargo test --lib --no-run` in the isolated `build/ci-test/croksor-default`
  target directory so `build/ci-test/croksor` is not invalidated), reads the
  unstripped x64 Croksor DLL with
  LLVM to check the combined first-party render stack against 16 KiB (this
  static estimate includes the thread wrapper and render worker; it excludes
  OS, runtime and external FFT frames, ingress polling and the separate
  writer; see the [phase evidence](binaural/VALIDATION.md) for measured
  scope), runs Zig unit tests and `native_library_probe.exe` compilation via
  `-TestOnly` (reusing the prebuilt `-O ReleaseSafe` `merula-scheduler.exe`
  and executing the unified `modules/zig-scheduler/tests_root.zig` suite,
  including `signal_levels.zig` and `lsac_filter.zig`, in
  `-O Debug` by default, with `-TestOptimize ReleaseSafe` available for opt-in
  optimized unit test runs and `build/zig-local-cache` cached alongside
  `build/zig-cache`), scheduler lifecycle (`Test-Scheduler.py`), native ASIO
  loader (`Test-NativeLibrary.py` inside the elevated install-layout stage,
  writing `build/ci-logs/native-library.json`), non-elevated web-host and
  playback migration contracts (`Test-WebHostUser.ps1`, running
  `Test-WebHost.py` and `Test-PlaybackMigration.py` and writing
  `build/ci-logs/playback-migration.json`), Python `unittest` suites across
  `modules/pipeline-init` and `modules/telemetry`, primary native ring and
  raw-tap DLL integration suites (`python tools/endpoint-probe/Test-NativeSend.py`,
  `python tools/endpoint-probe/Test-NativeReceiver.py --receiver-dll build/nsp-product/receiver/release/nsp_native_receiver.dll`,
  and `python tools/endpoint-probe/Test-Telemetry.py --dll build/nsp-product/runtime/release/nsp_croksor.dll`),
  live recording isolation
  (`modules/croksor/Test-RecordingIsolation.py`, writing
  `build/ci-logs/recording-isolation.json`), standalone spatial renderer DLL
  loading (`tools/spatial-renderer/Test-Load.py`), synthetic profile
  extraction (`tools/capture-profile/test_extract.py`), and offline profile
  import validation (`tools/capture-profile/test_resolve.py`).
- `test-rust-offline` (`windows-2022`, `needs: changes`): depends only on
  `changes` and runs in parallel with `build-and-lint` using
  `tools/ci/Test-Candidate.ps1 -Suite LsacAdapter,Binaural,MediaFoundationDecoder -SkipCrossPlatform`
  (preserving logs as
  `public-windows-logs-rust-offline-<run_id>-<run_attempt>`), running the
  isolated `LsacAdapter`, `Binaural` (renderer, dispatch and Windows profile
  tests), and `MediaFoundationDecoder` (`nsp-mf-decoder` and
  `bridge-family-dolby` unit tests, without `--features upstream-fixtures`)
  offline Rust suites.
- `test-native-cpp` (`windows-2022`, `needs: changes`): depends only on
  `changes` and runs in parallel with `build-and-lint`, preparing only the
  pinned LLVM and Zig toolchains and running
  `tools/ci/Test-Candidate.ps1 -Suite Wasapi,SincResampler,NativeCapture,Asio,SpatialRenderer,FreeSurround,PackageRelease -SkipCrossPlatform`
  (preserving logs as
  `public-windows-logs-native-cpp-<run_id>-<run_attempt>`), covering the
  isolated C/C++ and Zig host-ABI suites (including the `Wasapi` mock-pool and
  spatial-endpoint binaries `wasapi_pool_tests.exe`,
  `spatial_endpoint_guard_tests.exe`, and
  `spatial_endpoint_windows_tests.exe`, plus
  `tools/asio-output/Test-ControlWorker.py` for the fake-DLL ASIO
  owner-worker lifecycle test in `output_control_tests.zig`) and
  `PackageRelease` (`tools/ci`).
- `source-and-contracts` (`ubuntu-latest`,
  `needs: [changes, build-and-lint, test-core, test-rust-offline, test-native-cpp]`,
  `if: always()`): verifies that all five upstream jobs succeeded (or were
  intentionally skipped on `workflow_dispatch`) and rejects any skipped shard
  on `push` or `pull_request` so branch-protection rules targeting
  `source-and-contracts` remain intact.

Because `.github/workflows/lint.yml` (`cross-platform-tests`) already gates the
six cross-platform Python and Node suites (`modules/croksor`,
`tools/edid-probe`, `modules/visualization-contract`,
`tools/capture-profile/test_pe_helpers.py`,
`modules/visualization-frontend` via `npm run test:offline`, and
`modules/browser-identity` via `atomic-file.test.mjs`,
`media-internals-cache.test.mjs`, and `worker-agent.test.mjs`), `.github/workflows/windows-build.yml`
passes `-SkipCrossPlatform` to `tools/ci/Test-Candidate.ps1` and omits
`actions/setup-node`. Core still runs the release-DLL tests for headphones,
PCM ingress and the LIRA pipeline. Linux skips these device-free contracts. Omitting `-SkipCrossPlatform` (the default for local runs
and `.github/workflows/windows-release.yml`) continues to execute all suites
including those six cross-platform suites.

To refresh any of the three `tools/ci/requirements-*.txt` lockfiles when
upgrading a pinned Python tool, regenerate the affected file with
`uv pip compile --universal --python-version 3.12 --generate-hashes` (see
[AGENTS.md](../AGENTS.md)), update `docs/core-source-manifest.json`, and
verify with `python -m unittest discover -s tools/ci -p 'test_*.py' -v` and
`python tools/ci/Verify-Candidate.py`. Similarly, when refreshing a pinned
GitHub Action across `.github/workflows/*.yml`, resolve the target release tag
to its full 40-character commit SHA, update the trailing `# vX.Y.Z` version
comment, refresh `docs/core-source-manifest.json`, and verify with
`python -m unittest discover -s tools/ci -p 'test_*.py' -v`,
`actionlint .github/workflows/*.yml`, and `python tools/ci/Verify-Candidate.py`
(see [AGENTS.md](../AGENTS.md)).

In `build-and-lint`, `tools/Build-Product.ps1 -SkipCroksorTests` builds the
release `nsp_croksor.dll` (`--release --features aoip-output`) and executes the
offline Rust unit tests for `modules/native-receiver`, the FSA build-time tests
via `modules/fsa-integration/Build-Integration.ps1` including
`nsp-control-test.exe`, `audio-layout-test.exe` (invoked with no arguments to
run pure-logic assertions), and headless `popup-test.exe` (leaving
hardware-dependent `profile-test.exe` unexecuted), and the synthetic Media
Foundation binaries `NspMixerTest.exe`, `NspQueueTest.exe`, `NspRecoveryTest.exe`
and `NspStagingSecurityTest.exe`. The staging test checks file integrity and
reparse-point handling and exercises additional ACL checks when elevated.
Hardware-dependent `NspMftTest.exe` and `NspSpatialTest.exe` remain unexecuted.

In `.github/workflows/windows-build.yml`, the `rust-target-*` cache also
preserves `work/roar-product-1.2.1` and `build/ci-test/croksor-default`, keyed on
`tools/ci/Prepare-Windows.ps1`, `modules/croksor/RoarSource.ps1`,
the seven ordered patches, SOFA inputs, Cargo lockfiles and Rust sources, while `tools/ci/Prepare-Windows.ps1`
keeps verified `work/roar-product-1.2.1` checkouts and their file timestamps intact
so Cargo reuses cached `aom-roar` and `nsp-croksor` artifacts on warm runs. The
offline differential DSP probe lives at `modules/croksor/examples/dsp_fixture.rs`
(`cargo run --example dsp_fixture`) rather than under `modules/croksor/tests/`.

Default-feature Croksor code is checked in `windows-build.yml` by
`tools/ci/Test-Candidate.ps1` (`cargo test --lib --no-run` in
`build/ci-test/croksor-default` with default features). Release-profile
(`--release --features aoip-output`) Croksor
behavior is exercised in `windows-build.yml` via the compiled release
`nsp_croksor.dll` (COFF export verification, `Check-BinauralStack.py`,
`Test-Scheduler.py`, and `Test-WebHostUser.ps1`), while full release-profile
Croksor tests (`cargo test --release --features aoip-output`) continue to run
in `.github/workflows/windows-release.yml` and standalone local
`tools/Build-Product.ps1` runs without `-SkipCroksorTests`.

In `.github/workflows/windows-build.yml`, results and logs are retained in
`build/ci-logs/` with read-only permissions and no release is published.

## Tag-triggered release workflow

`.github/workflows/windows-release.yml` runs on `push` tags matching `v*` and
manual `workflow_dispatch` (with an optional `dry_run` boolean input, defaulting
to `true`). It keeps top-level permissions read-only (`contents: read`) and
splits work into four least-privilege jobs with all actions pinned to full
40-character commit SHAs:

- `static-lint` (reusable `.github/workflows/lint.yml` on `ubuntu-latest`,
  `contents: read`): runs the full static Linux lint suite before any Windows
  build or packaging begins, blocking downstream jobs on any lint or manifest
  failure.
- `build-and-package` (`windows-2022`, `needs: static-lint`, `contents: read`):
  runs source verification, pinned bootstrap
  (`tools/ci/Prepare-Windows.ps1 -Stage All`), native Windows linting
  (`tools/ci/Lint-Windows.ps1`), product and FreeSurround build, isolated
  contracts, and post-build manifest verification, then runs
  `tools/ci/Package-Release.py` to produce deterministic binary and
  corresponding-source ZIP archives plus `SHA256SUMS`, uploads them under a
  run-scoped artifact name (`release-bundle-<run_id>-<run_attempt>`), and
  exports the uploaded artifact name and ID as job outputs.
- `attest-release` (`ubuntu-latest`, `needs: build-and-package`,
  `contents: read`, `id-token: write`, `attestations: write`): downloads the
  staged artifact using the name exported by `build-and-package`, verifies
  `SHA256SUMS` via `sha256sum -c SHA256SUMS`, and attests both ZIP archives and
  `SHA256SUMS` with `actions/attest-build-provenance`. This job runs on both tag
  pushes and dry runs without ever requesting `contents: write`.
- `create-draft-release` (`ubuntu-latest`,
  `needs: [build-and-package, attest-release]`, `contents: write`): gated at the
  job level to `v*` tag pushes and manual `workflow_dispatch` runs on `v*` tags
  with `dry_run: false` (skipped completely on dry runs). Downloads the staged
  artifact, verifies `SHA256SUMS`, queries existing GitHub Releases (including
  drafts) for the release tag so re-runs fail safely instead of creating a
  duplicate draft, passes `--prerelease` when the tag includes a hyphenated
  SemVer prerelease identifier (after stripping any `+` build metadata), and
  creates a draft GitHub Release attaching both ZIP archives and `SHA256SUMS`.

Installer creation and audio hardware playback verification remain manual steps
outside hosted CI; see [release preparation](release.md).

Joint CPU/OpenVINO and inference models are outside this hosted job. The local
candidate full build additionally covered `-WasapiUpmix` using a prepared SDK.
Model availability, inference acceptance and device playback remain distinct.

## Verification records

Use the [Merula Windows runs](https://github.com/creep-crow/Merula/actions/workflows/windows-build.yml)
for a given commit and the [binaural validation record](binaural/VALIDATION.md)
for acoustic and runtime results. The older results below predate the ROAR
1.2.1 integration.

### Historical build and test results

The refreshed candidate completed the full local product build with MFT, PCM,
browser identity, WASAPI and CPU upmix. Local checks passed: 22 isolated
scheduler tests, 17 web-host contracts, 51 endpoint-preparation tests, 36
telemetry tests, synthetic CAB/MSU extraction and the selected frontend tests.
Zig units passed with one explicitly skipped fake-ASIO-ABI case. Two test-only
DLL paths were aligned with the actual product output; production algorithms
were not changed for those tests.

The subsequent shared-backend/frontend refresh passed the language and
configuration regressions and 18 web-host contracts for each of the default,
Chinese and unknown-language fallback cases. The public ORT CPU library built
with explicit development dependency paths. The shared Rust initialization
fallback fixture passed against the private implementation with identical
imported source. These checks leave the hosted inference scope unchanged.

The GitHub-hosted cold bootstrap, product build and isolated contracts passed
for implementation commit `c9b0eeb`; see the
[successful dev run](https://github.com/BestGreed/NativeSpatialPipe/actions/runs/44972768641).
Subsequent README and workflow-trigger edits leave the implementation unchanged.
Source checks, isolated contracts, device playback and installer acceptance
keep their own evidence.
